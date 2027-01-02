//! Desktop pet backend (v-2 `lunac_core::pet` wiring).
//!
//! The Electron pet window loads the legacy `pet/host.html` from this daemon;
//! the same routes also back the Pet Console. Config lives in the canonical
//! `lunac.pet.v1.json` (`pet::load_config` / `pet::save_config`), while
//! `pet-state.json` is kept in sync for older consumers and the existing tests.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde_json::{json, Map, Value};

use super::{body_json, query_param, Response};
use lunac_core::{paths, pet, pet_voice};

/// R2：桌宠状态只写 `state/pet/pet-state.json`，绝不再回写 `ModuleData/`。
fn state_path(root: &Path) -> PathBuf {
    paths::pet_state_path(root)
}

/// 旧位置只做一次性只读回退；迁移本体在 `migration.rs`。
fn legacy_state_path(root: &Path) -> PathBuf {
    paths::legacy_module_data_dir(root)
        .join("pet")
        .join("pet-state.json")
}

fn read_state_text(root: &Path) -> Option<String> {
    let path = state_path(root);
    if let Ok(text) = std::fs::read_to_string(&path) {
        return Some(text);
    }
    std::fs::read_to_string(legacy_state_path(root)).ok()
}

fn default_state() -> Value {
    json!({
        "config": {
            "image": "",
            "model": "",
            "scale": 1.0,
            "offsetX": 0.0,
            "offsetY": 0.0,
            "rotation": 0.0,
            "clickThrough": false,
            "topmost": true,
            "visible": true,
            "winW": 320.0,
            "winH": 510.0,
            "petThinkingEffort": pet::PET_THINKING_EFFORT_DEFAULT
        },
        "proactive": {
            "enabled": false,
            "intervalSec": 300,
            "dailyCap": 20,
            "pollSec": 45,
            "gapSec": 90,
            "diffThreshold": 0.15
        },
        "voice": {
            "enabled": false,
            "voice": "",
            "rate": 1.0,
            "volume": 1.0,
            "asr": false
        },
        "persona": {
            "activePetPersonaId": "",
            "startupHotkeyResume": true
        }
    })
}

/// Read `pet-state.json` merged over the defaults (no canonical config overlay).
fn read_state(root: &Path) -> Value {
    let text = read_state_text(root);
    match text.and_then(|raw| serde_json::from_str::<Value>(&raw).ok()) {
        Some(Value::Object(map)) => {
            let mut base = default_state();
            merge_object(base.as_object_mut().unwrap(), &map);
            base
        }
        _ => default_state(),
    }
}

/// Overlay the canonical `PetConfig` onto the legacy state's `config` object.
///
/// Numbers whose value did not change keep their original JSON representation
/// (`420` stays `420`, not `420.0`), which keeps older consumers / tests that
/// compare against the stored shape working.
fn merge_canonical_config(state: &mut Value, cfg: &pet::PetConfig) {
    let canonical = config_value(cfg);
    let Some(target) = state.get_mut("config").and_then(Value::as_object_mut) else {
        if let Some(map) = state.as_object_mut() {
            map.insert("config".to_string(), canonical);
        }
        return;
    };
    let Some(source) = canonical.as_object() else {
        return;
    };
    for (key, value) in source {
        // Don't add `null` placeholders (`posX` / `posY`) that the legacy state
        // never had; keep the stored shape for older consumers.
        if value.is_null() && !target.contains_key(key) {
            continue;
        }
        let same_number = matches!(
            (target.get(key), value),
            (Some(Value::Number(existing)), Value::Number(incoming))
                if existing.as_f64() == incoming.as_f64()
        );
        if !same_number {
            target.insert(key.clone(), value.clone());
        }
    }
}

/// Combined state: config follows the canonical `PetConfig`; proactive also
/// follows `lunac.pet.v1.json` when it carries one (v-2's `normalize_proactive`
/// writes it there so the display window sees the same setting).
fn load_state(root: &Path) -> Value {
    let mut state = read_state(root);
    let cfg = pet::load_config(root);
    merge_canonical_config(&mut state, &cfg);
    if let Some(proactive) = cfg.extra.get("proactive") {
        if let Some(map) = state.as_object_mut() {
            map.insert("proactive".to_string(), proactive.clone());
        }
    }
    state
}

fn save_state(root: &Path, state: &Value) -> Result<(), String> {
    let path = state_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let text = serde_json::to_string_pretty(state).map_err(|error| error.to_string())?;
    std::fs::write(path, text).map_err(|error| error.to_string())
}

fn merge_object(target: &mut Map<String, Value>, patch: &Map<String, Value>) {
    for (key, value) in patch {
        match (target.get_mut(key), value) {
            (Some(Value::Object(existing)), Value::Object(incoming)) => {
                merge_object(existing, incoming);
            }
            _ => {
                target.insert(key.clone(), value.clone());
            }
        }
    }
}

fn request_object(body: &[u8]) -> Result<Map<String, Value>, Response> {
    match body_json(body) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(Response::error(
            "400 Bad Request",
            "body must be a JSON object",
        )),
        Err(error) => Err(Response::error("400 Bad Request", error)),
    }
}

fn json_value(raw: String) -> Value {
    serde_json::from_str::<Value>(&raw).unwrap_or_else(|error| {
        json!({ "ok": false, "error": format!("invalid JSON from pet core: {error}") })
    })
}

fn json_response(raw: String) -> Response {
    Response::ok(json_value(raw))
}

fn config_value(cfg: &pet::PetConfig) -> Value {
    serde_json::to_value(cfg).unwrap_or_else(|_| json!({}))
}

fn model_dir(cfg: &pet::PetConfig) -> Option<PathBuf> {
    if cfg.model.trim().is_empty() {
        return None;
    }
    pet::pet_model_dir_from_path(&cfg.model).ok()
}

/// 模型参数表 = `*.cdi3.json` 全量参数（`pet::read_model_params`）
/// + `lunac.pet.json` / `lunac.params.json` 里存的置顶值
/// + `lunac.pet.v1.json` 里记住的参数快照（`params[<model>][<id>] = 数值`）。
///
/// 配置里的快照优先级最高：它就是用户上次拖滑块后存下的当前值。
fn model_params(cfg: &pet::PetConfig, dir: &Path) -> Vec<Value> {
    let mut params = pet::read_model_params(dir);
    if params.is_empty() {
        return params;
    }
    let Some(table) = cfg.extra.get("params").and_then(Value::as_object) else {
        return params;
    };
    let model = cfg.model.trim();
    // `params` 既可能是 `{ <model>: { id: 数值 } }`，也可能直接是 `{ id: 数值 }`。
    let flat_numbers = !table.is_empty() && table.values().all(Value::is_number);
    let mut saved: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
    if flat_numbers {
        for (id, value) in table {
            if let Some(number) = value.as_f64() {
                saved.insert(id.clone(), number);
            }
        }
    } else {
        for (key, value) in table {
            if !model_matches_key(model, key) {
                continue;
            }
            let Some(entries) = value.as_object() else {
                continue;
            };
            for (id, number) in entries {
                if let Some(number) = number.as_f64() {
                    saved.insert(id.clone(), number);
                }
            }
        }
    }
    if saved.is_empty() {
        return params;
    }
    for item in params.iter_mut() {
        let Some(id) = item.get("id").and_then(Value::as_str).map(str::to_string) else {
            continue;
        };
        let Some(number) = saved.get(&id).copied() else {
            continue;
        };
        if let Some(map) = item.as_object_mut() {
            map.insert("value".to_string(), json!(number));
        }
    }
    params
}

/// 配置里 `params` 表的键是模型路径（历史上正反斜杠 / 大小写都出现过）。
fn model_matches_key(model: &str, key: &str) -> bool {
    if key == model {
        return true;
    }
    let norm = |s: &str| s.replace('\\', "/").to_ascii_lowercase();
    let (model, key) = (norm(model), norm(key));
    if model.is_empty() {
        return false;
    }
    model == key || model.ends_with(&key) || key.ends_with(&model)
}

/// Computed fields returned by `config_with_extra_motions`; they must never be
/// persisted back into `lunac.pet.v1.json` (they are derived from the folder).
const COMPUTED_CONFIG_KEYS: [&str; 11] = [
    "extraMotions",
    "extraExpressions",
    "physicsOutputs",
    "pinnedParams",
    "idleMotions",
    "motionList",
    "chains",
    "motionChains",
    "paramAliases",
    "hotkeys",
    "reloadModel",
];

fn clean_config_patch(patch: &Map<String, Value>) -> Map<String, Value> {
    patch
        .iter()
        .filter(|(key, _)| !COMPUTED_CONFIG_KEYS.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn apply_config_patch(current: &pet::PetConfig, patch: &Map<String, Value>) -> pet::PetConfig {
    let mut base = config_value(current);
    if let Some(map) = base.as_object_mut() {
        for key in COMPUTED_CONFIG_KEYS {
            map.remove(key);
        }
        merge_object(map, &guard_config_patch(patch));
    }
    serde_json::from_value::<pet::PetConfig>(base)
        .map(pet::PetConfig::normalize)
        .unwrap_or_else(|_| current.clone())
}

/// 切片 1：防清空守卫。
///
/// 隐藏 / 退出 / 拖动落盘都是**增量**补丁：没显式 `clearModel: true` 时，空
/// `model` 绝不覆盖已有的非空值；补丁里没出现的字段根本不进 `merge_object`，
/// 所以 `params` / `hotkeys` / `motions` / `chains` / `activeLoopMotionId` /
/// `activeLoopChainId` / `scale` / `rotation` / `offsetX` / `offsetY` /
/// `winX..winH` 一律完整保留。`clearModel` 只是本次请求的控制开关，不写进配置。
fn guard_config_patch(patch: &Map<String, Value>) -> Map<String, Value> {
    let clear_model = patch
        .get("clearModel")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    patch
        .iter()
        .filter(|(key, value)| match key.as_str() {
            "clearModel" => false,
            "model" => {
                clear_model || !value.as_str().map(str::trim).unwrap_or("").is_empty()
            }
            _ => true,
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

// ── status / config ─────────────────────────────────────────────

fn status(root: &Path) -> Response {
    let cfg = pet::load_config(root);
    let state = load_state(root);
    let model = cfg.model.trim().to_string();
    let dir = model_dir(&cfg);

    let (model_info, motions, exp3, hotkeys, chains, params, aliases, scan) = if model.is_empty() {
        (
            json!(pet::ModelInfo::default()),
            json!([]),
            json!([]),
            json!([]),
            json!({ "motions": {}, "updatedAt": 0 }),
            json!([]),
            json!({ "aliases": {}, "updatedAt": 0 }),
            Value::Null,
        )
    } else {
        let info = serde_json::to_value(pet::read_model_info(Path::new(&model)))
            .unwrap_or(Value::Null);
        let scan = dir
            .as_ref()
            .and_then(|dir| pet::scan_model_folder(&dir.to_string_lossy()).ok())
            .unwrap_or(Value::Null);
        let (chains, params, aliases) = match dir.as_ref() {
            Some(dir) => (
                pet::read_motion_chains(dir),
                Value::Array(model_params(&cfg, dir)),
                pet::read_param_aliases(dir),
            ),
            None => (
                json!({ "motions": {}, "updatedAt": 0 }),
                json!([]),
                json!({ "aliases": {}, "updatedAt": 0 }),
            ),
        };
        (
            info,
            json_value(pet::motion_files_json(&model)),
            json_value(pet::exp3_files_json(&model)),
            // 只认 `lunac.pet.json`（旧 `lunac-live2d/lunac.hotkeys.json` 可能停在空的
            // `{"hotkeys":[]}`，读它 = 控制台热键整表丢失）。
            dir.as_ref()
                .map(|dir| Value::Array(pet::read_hotkeys(dir)))
                .unwrap_or_else(|| json!([])),
            chains,
            params,
            aliases,
            scan,
        )
    };

    Response::ok(json!({
        "ok": true,
        "state": state,
        "config": pet::config_with_extra_motions(&cfg),
        "proactive": state.get("proactive").cloned().unwrap_or(Value::Null),
        "voice": state.get("voice").cloned().unwrap_or(Value::Null),
        "voiceStatus": voice_status(root),
        "persona": state.get("persona").cloned().unwrap_or(Value::Null),
        "modelInfo": model_info,
        "motions": motions,
        "exp3": exp3,
        "hotkeys": hotkeys,
        "chains": chains,
        "params": params,
        "aliases": aliases,
        "scan": scan,
    }))
}

// ── 子模块 ─────────────────────────────────────────────────────
//
// 本文件只保留共享小工具、`dispatch` 分发入口与对外再导出；
// 各路由实现按域拆到下面三个子模块，对外仍走 `routes::pet::*`。
mod accessory_routes;
mod config_routes;
/// 纯文本人格语言数据库（`.jsonl`）读写 + Top 3–5 轻量召回。
/// `routes::agent::pet` 也要直接调 [`corpus_routes::recall_persona_corpus`]，
/// 所以模块本身对 crate 可见。
pub(crate) mod corpus_routes;
mod proactive_routes;
mod sticker_proxy;
mod voice_routes;

#[cfg(test)]
mod tests;

use accessory_routes::*;
use config_routes::*;
use corpus_routes::*;
use proactive_routes::*;
use sticker_proxy::*;
use voice_routes::*;

pub use proactive_routes::hydrate_proactive_from_disk;
/// Track A：`GET /api/pet/events` 的 SSE 长连接入口（`main.rs` 在 `handle_connection`
/// 里接管，照 `/ws/events` 那条分支）。
pub use voice_routes::serve_events;

pub fn dispatch(root: &Path, method: &str, rest: &str, target: &str, body: &[u8]) -> Response {
    if method == "GET" && rest == "host.html" {
        return host_html(target);
    }
    if method == "GET" {
        if let Some(asset) = rest.strip_prefix("engine/") {
            return engine_asset(root, asset);
        }
        if let Some(hex) = rest.strip_prefix("fs/") {
            return fs_asset(root, hex);
        }
    }

    let route = rest.trim_end_matches('/');
    match (method, route) {
        ("GET", "status") => status(root),
        ("GET", "config") => config_get(root),
        ("POST", "config") => config_post(root, body),
        ("POST", "scan-folder") => scan_folder(body),
        // 切片 2：桌宠穿透态 Alt+右键 全局鼠标钩子（启停 / 边界同步 / 命中轮询）。
        ("POST", "mouse-hook") => mouse_hook_post(body),
        ("GET", "mouse-hook/poll") | ("POST", "mouse-hook/poll") => mouse_hook_poll(target),

        ("GET", "params") => params_get(root),
        ("POST", "params") => params_post(root, body),
        ("GET", "param-aliases") => aliases_get(root),
        ("POST", "param-aliases") => aliases_post(root, body),
        ("GET", "physics-outputs") => physics_outputs(root),

        // 独立挂件（Live2D 模型 / 静态贴图）：持久化 + 目录扫描 + 实时派发。
        ("GET", "accessories") => accessories_get(root),
        ("POST", "accessories") => accessories_post(root, body),
        ("POST", "accessories/scan") => accessories_scan(body),
        ("POST", "accessories/trigger") => accessories_trigger(body),

        ("GET", "hotkeys") => hotkeys_get(root),
        ("POST", "hotkeys") => hotkeys_post(root, body),
        ("GET", "exp3") => exp3_get(root),
        ("GET", "motions") => motions_get(root),
        ("POST", "motions/create") => motion_create(root, body),
        ("POST", "motions/write") => motion_write(root, body),
        ("POST", "motions/delete") => motion_delete(root, body),
        ("POST", "motions/rename") => motion_rename(root, body),
        ("POST", "motions/idle") => motion_idle(root, body),
        ("GET", "chains") => chains_get(root),
        ("POST", "chains") => chains_post(root, body),

        ("GET", "proactive") => proactive_get(root),
        ("POST", "proactive") => proactive_post(root, body),
        // Batch 21：主动搭话引擎的事件表（进程内，不落盘）。
        ("GET", "proactive/events") => proactive_events(root),
        ("POST", "proactive/test") => proactive_test(body),
        ("POST", "proactive/drain") => proactive_drain(root),
        ("POST", "proactive/visibility") => proactive_visibility(body),
        ("GET", "voice") => voice_get(root),
        // Track A：桌宠事件流（SSE）。缓冲兜底帧；长连接走 `serve_events`。
        ("GET", "events") => events_frame(),
        ("POST", "voice") => voice_post(root, body),
        ("POST", "voice/service") => voice_service(root, body),
        ("POST", "voice/download") => voice_download(root, body),
        ("POST", "voice/download/pause") => voice_download_pause(),
        ("POST", "voice/download/resume") => voice_download_resume(),
        ("POST", "voice/import-zip") => voice_import_zip(root, body),
        ("POST", "voice/speak") => voice_speak(root, body),
        // 块 ⑤：立刻闭麦（掐掉正在播的朗读 + 让还在合成的那一句放弃出声）。
        ("POST", "voice/stop") => voice_stop(),
        // Slice S1a：真看屏 ROI WinRT OCR 采集（失败静默回空摘录）。
        ("POST", "context/capture") => context_capture(root, body),
        // Wave 2：外网表情包安全代理（SSRF IP 黑名单 + 逐跳重验 + Magic Bytes）。
        ("GET", "sticker/fetch") => sticker_fetch(target),
        ("GET", "persona") => {
            let state = load_state(root);
            Response::ok(json!({ "ok": true, "persona": state["persona"].clone() }))
        }
        ("POST", "persona") => persona_post(root, body),
        // Slice S1a：人格提示词自举建议池（待审 → 采纳并入 prompt / 删除）。
        ("GET", "persona/suggestions") => persona_suggestions_get(root, target),
        ("POST", "persona/suggestions/add") => persona_suggestions_add(root, body),
        ("POST", "persona/suggestions/adopt") => persona_suggestions_adopt(root, body),
        ("POST", "persona/suggestions/delete") => persona_suggestions_delete(root, body),
        // 纯文本人格语言数据库（`.jsonl`）：预览 / 导入 / 删除 / 清空。
        ("GET", "persona-corpus") => persona_corpus_get(root, target),
        ("POST", "persona-corpus/import") => persona_corpus_import(root, body),
        ("POST", "persona-corpus/delete") => persona_corpus_delete(root, body),
        ("POST", "persona-corpus/clear") => persona_corpus_clear(root, body),
        ("GET", "personas") => {
            let state = load_state(root);
            let active = state["persona"]["activePetPersonaId"]
                .as_str()
                .unwrap_or("gentle");
            super::pet_v4::personas_list(root, active)
        }
        ("POST", "personas/save") => super::pet_v4::personas_save(root, body),
        ("POST", "personas/delete") => super::pet_v4::personas_delete(root, body),
        ("GET", "memory") => super::pet_v4::memory_get(root, target),
        ("POST", "memory") => super::pet_v4::memory_save(root, body),
        ("GET", "sessions") => super::pet_v4::session_get(root, target),
        ("POST", "sessions/append") => super::pet_v4::session_append(root, body),
        ("POST", "sessions/clear") => super::pet_v4::session_clear(root, body),
        ("GET", "ui-skin") => super::pet_v4::ui_skin_get(root),
        ("POST", "ui-skin") => super::pet_v4::ui_skin_save(root, body),
        ("GET", "ui-skin/asset") => super::pet_v4::ui_skin_asset(target),
        ("GET", "touch-profile") => super::pet_v4::touch_profile_get(root),
        ("POST", "touch-profile") => super::pet_v4::touch_profile_save(root, body),

        _ => Response::error("404 Not Found", "unknown pet action"),
    }
}
