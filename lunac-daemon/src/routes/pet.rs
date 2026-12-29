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

fn config_get(root: &Path) -> Response {
    let cfg = pet::load_config(root);
    Response::ok(json!({
        "ok": true,
        "config": pet::config_with_extra_motions(&cfg),
    }))
}

fn config_post(root: &Path, body: &[u8]) -> Response {
    let patch = match request_object(body) {
        Ok(map) => map,
        Err(response) => return response,
    };
    let clean = clean_config_patch(&patch);
    let current = pet::load_config(root);
    let mut cfg = apply_config_patch(&current, &clean);

    let mut resolved_model: Option<String> = None;
    let mut model_dir_hint: Option<String> = None;
    let mut scan: Option<Value> = None;
    let mut valid = true;

    if let Some(model_value) = clean.get("model").and_then(Value::as_str) {
        let model = model_value.trim();
        if model.is_empty() {
            // 切片 1：没显式 `clearModel: true` 就不清空已配好的形象。
            if clean.get("clearModel").and_then(Value::as_bool).unwrap_or(false) {
                cfg.model.clear();
            }
        } else {
            let path = Path::new(model);
            if path.is_dir() {
                // The console picks a model *folder*; the engine needs the
                // concrete `*.model3.json` inside it (v-2 import behaviour).
                model_dir_hint = Some(model.to_string());
                match pet::scan_model_folder(model) {
                    Ok(scan_value) => {
                        let first = scan_value
                            .get("model3")
                            .and_then(Value::as_array)
                            .and_then(|items| items.first())
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        scan = Some(scan_value);
                        match first {
                            Some(found) => {
                                cfg.model = found.clone();
                                resolved_model = Some(found);
                            }
                            None => {
                                cfg.model.clear();
                                valid = false;
                            }
                        }
                    }
                    Err(error) => {
                        cfg.model.clear();
                        valid = false;
                        scan = Some(json!({ "ok": false, "error": error }));
                    }
                }
            } else if path.is_file() {
                cfg.model = model.to_string();
                resolved_model = Some(model.to_string());
            } else {
                cfg.model = model.to_string();
                valid = false;
            }
        }
    }
    if let Some(image) = clean.get("image").and_then(Value::as_str) {
        let image = image.trim();
        if !image.is_empty() && !Path::new(image).is_file() {
            valid = false;
        }
    }
    // Batch 21：桌宠思考力度只认 off / low / medium（其余回落 low）。`PetConfig::normalize`
    // 已经过同一口径，这里只是把收敛后的值同步回 state / 回包。
    cfg.pet_thinking_effort =
        pet::normalize_pet_thinking_effort(&cfg.pet_thinking_effort);

    if let Err(error) = pet::save_config(root, &cfg) {
        return Response::error("500 Internal Server Error", error);
    }

    // Batch B：主动搭话的开关与冷却周期也随 `POST /api/pet/config` 同步进进程内引擎，
    // 这样频次在控制台改完立刻生效（落盘照旧由 `pet.json` 负责）。放在 `save_config`
    // 成功之后 —— 落盘失败时不能把引擎改成磁盘上并不存在的那份配置。
    if let Some(secs) = clean
        .get("proactiveCooldownSecs")
        .and_then(Value::as_u64)
        .or_else(|| {
            clean
                .get("proactive")
                .and_then(|proactive| proactive.get("cooldownSecs"))
                .and_then(Value::as_u64)
        })
    {
        lunac_core::pet_proactive::set_cooldown_secs(secs);
    }
    if let Some(enabled) = clean
        .get("proactiveEnabled")
        .and_then(Value::as_bool)
        .or_else(|| {
            clean
                .get("proactive")
                .and_then(|proactive| proactive.get("enabled"))
                .and_then(Value::as_bool)
        })
    {
        lunac_core::pet_proactive::set_enabled(enabled);
        // Slice B1：重新打开主动反应时，顺带把低功耗感知线程拉起来（隐藏态仍深睡）。
        if enabled {
            lunac_core::pet_perception::ensure_started();
        }
    }
    // Slice H1a：免打扰（`dnd`）与分场景开关（`scenes`）也随 config 同步进引擎。
    // 嵌套 `proactive.{dnd,scenes}` 后同步，好让它盖过可能同时出现的顶层字段。
    let proactive_patch = Value::Object(clean.clone());
    sync_proactive_flags(&proactive_patch);
    if let Some(proactive) = clean.get("proactive") {
        sync_proactive_flags(proactive);
    }
    // 切片 1：本次请求已经把用户确认过的开关 / 频次同步进引擎 ⇒ 置为已初始化，
    // 后面懒回灌不许再用盘上那份旧值盖回来。
    mark_proactive_hydrated();

    // Keep `pet-state.json` in sync for older daemon consumers / tests. Merge
    // the requested patch (rather than serializing `PetConfig`) so numeric
    // representations such as `winW: 420` survive unchanged.
    let mut state = read_state(root);
    if let Some(map) = state.get_mut("config").and_then(Value::as_object_mut) {
        // 同一份守卫：`clearModel` 控制开关不入盘，空 `model` 不覆盖已有值。
        merge_object(map, &guard_config_patch(&clean));
        map.insert("model".to_string(), json!(cfg.model));
        map.insert("image".to_string(), json!(cfg.image));
        // 存的是**收敛后**的值，不是客户端原样传来的那个。
        map.insert(
            "petThinkingEffort".to_string(),
            json!(cfg.pet_thinking_effort),
        );
    }
    if let Err(error) = save_state(root, &state) {
        return Response::error("500 Internal Server Error", error);
    }

    if model_dir_hint.is_none() {
        model_dir_hint = model_dir(&cfg).map(|dir| dir.to_string_lossy().to_string());
    }
    Response::ok(json!({
        "ok": true,
        "valid": valid,
        "config": pet::config_with_extra_motions(&cfg),
        "resolvedModel": resolved_model,
        "modelDir": model_dir_hint,
        "scan": scan,
    }))
}

fn scan_folder(body: &[u8]) -> Response {
    let obj = match request_object(body) {
        Ok(map) => map,
        Err(response) => return response,
    };
    let Some(path) = obj.get("path").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "path is required");
    };
    if path.trim().is_empty() {
        return Response::error("400 Bad Request", "path is required");
    }
    if Path::new(path).is_dir() {
        match pet::scan_model_folder(path) {
            Ok(scan) => Response::ok(json!({ "ok": true, "scan": scan })),
            Err(error) => Response::ok(json!({ "ok": false, "error": error })),
        }
    } else {
        json_response(pet::scan_folder_json(path))
    }
}

// ── params / aliases / physics ──────────────────────────────────

fn params_get(root: &Path) -> Response {
    let cfg = pet::load_config(root);
    let params = model_dir(&cfg)
        .map(|dir| model_params(&cfg, &dir))
        .unwrap_or_default();
    Response::ok(json!({ "ok": true, "params": params }))
}

fn params_post(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let list: Vec<Value> = value
        .as_array()
        .cloned()
        .or_else(|| value.get("params").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    let cfg = pet::load_config(root);
    let Some(dir) = model_dir(&cfg) else {
        return Response::ok(json!({ "ok": false, "error": "模型为空或不存在" }));
    };
    match pet::write_params(&dir, &list) {
        Ok(()) => Response::ok(json!({ "ok": true })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

fn aliases_get(root: &Path) -> Response {
    let cfg = pet::load_config(root);
    let aliases = model_dir(&cfg)
        .map(|dir| pet::read_param_aliases(&dir))
        .unwrap_or_else(|| json!({ "aliases": {}, "updatedAt": 0 }));
    Response::ok(json!({
        "ok": true,
        "aliases": aliases.get("aliases").cloned().unwrap_or_else(|| json!({})),
        "updatedAt": aliases.get("updatedAt").cloned().unwrap_or(json!(0)),
    }))
}

fn aliases_post(root: &Path, body: &[u8]) -> Response {
    let obj = match request_object(body) {
        Ok(map) => map,
        Err(response) => return response,
    };
    let cfg = pet::load_config(root);
    let Some(dir) = model_dir(&cfg) else {
        return Response::ok(json!({ "ok": false, "error": "模型为空或不存在" }));
    };
    match pet::write_param_aliases(&dir, &Value::Object(obj)) {
        Ok(()) => Response::ok(json!({ "ok": true })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

fn physics_outputs(root: &Path) -> Response {
    let cfg = pet::load_config(root);
    json_response(pet::physics_outputs_json(&cfg.model))
}

// ── hotkeys / motions / exp3 ────────────────────────────────────

fn hotkeys_get(root: &Path) -> Response {
    let cfg = pet::load_config(root);
    // 权威读源是模型目录的 `lunac.pet.json`：以前的 `read_side_json` 读的是旧侧车
    // `lunac-live2d/lunac.hotkeys.json`，实机上那份停在 `{"hotkeys":[]}` —— 31 条热键全被无视。
    let hotkeys = model_dir(&cfg)
        .map(|dir| pet::read_hotkeys(&dir))
        .unwrap_or_default();
    Response::ok(json!({ "ok": true, "hotkeys": hotkeys }))
}

fn hotkeys_post(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let cfg = pet::load_config(root);
    let Some(dir) = model_dir(&cfg) else {
        return Response::ok(json!({ "ok": false, "error": "模型为空或不存在" }));
    };
    // 两种 body 都收：直接一个数组，或 `{ "hotkeys": [...] }`。
    let raw = if value.is_array() {
        value
    } else {
        value.get("hotkeys").cloned().unwrap_or_else(|| json!([]))
    };
    let normalized = pet::normalize_hotkeys(Some(&raw));
    // 直写 `lunac.pet.json`（不再写旧 sidecar）：读侧只认这一个文件，两边不同步就「存了丢」。
    match pet::write_model_pet(&dir, &json!({ "hotkeys": normalized })) {
        Ok(()) => {
            pet::notify_hotkeys_reload();
            Response::ok(json!({ "ok": true, "hotkeys": normalized }))
        }
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

fn exp3_get(root: &Path) -> Response {
    let cfg = pet::load_config(root);
    json_response(pet::exp3_files_json(&cfg.model))
}

fn motions_get(root: &Path) -> Response {
    let cfg = pet::load_config(root);
    json_response(pet::motion_files_json(&cfg.model))
}

fn body_model(root: &Path, obj: &Map<String, Value>) -> String {
    obj.get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| pet::load_config(root).model)
}

fn motion_create(root: &Path, body: &[u8]) -> Response {
    let obj = match request_object(body) {
        Ok(map) => map,
        Err(response) => return response,
    };
    let Some(name) = obj.get("name").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "name is required");
    };
    let ids: Vec<String> = obj
        .get("ids")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let duration = obj.get("duration").and_then(Value::as_f64).unwrap_or(2.0);
    let value = obj.get("value").and_then(Value::as_f64).unwrap_or(0.0);
    let include_physics = obj
        .get("includePhysics")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let model = body_model(root, &obj);
    json_response(pet::motion_create_json(
        &model,
        name,
        &ids,
        duration,
        value,
        include_physics,
    ))
}

fn motion_write(root: &Path, body: &[u8]) -> Response {
    let obj = match request_object(body) {
        Ok(map) => map,
        Err(response) => return response,
    };
    let Some(name) = obj.get("name").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "name is required");
    };
    let contents = obj
        .get("contents")
        .or_else(|| obj.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let model = body_model(root, &obj);
    json_response(pet::motion_write_json(&model, name, contents))
}

fn motion_delete(root: &Path, body: &[u8]) -> Response {
    let obj = match request_object(body) {
        Ok(map) => map,
        Err(response) => return response,
    };
    let Some(name) = obj.get("name").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "name is required");
    };
    let model = body_model(root, &obj);
    json_response(pet::motion_delete_json(&model, name))
}

fn motion_rename(root: &Path, body: &[u8]) -> Response {
    let obj = match request_object(body) {
        Ok(map) => map,
        Err(response) => return response,
    };
    let from = obj
        .get("from")
        .or_else(|| obj.get("oldName"))
        .and_then(Value::as_str);
    let to = obj
        .get("to")
        .or_else(|| obj.get("newName"))
        .and_then(Value::as_str);
    let (Some(from), Some(to)) = (from, to) else {
        return Response::error("400 Bad Request", "from and to are required");
    };
    let model = body_model(root, &obj);
    json_response(pet::motion_rename_json(&model, from, to))
}

fn motion_idle(root: &Path, body: &[u8]) -> Response {
    let obj = match request_object(body) {
        Ok(map) => map,
        Err(response) => return response,
    };
    let Some(name) = obj.get("name").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "name is required");
    };
    let on = obj.get("on").and_then(Value::as_bool).unwrap_or(true);
    let model = body_model(root, &obj);
    json_response(pet::set_idle_motion_json(&model, name, on))
}

// ── chains ──────────────────────────────────────────────────────

fn chains_get(root: &Path) -> Response {
    let cfg = pet::load_config(root);
    let dir = model_dir(&cfg);
    // 前端（`PetConsole.tsx`）同时读 `chains`（动作链整表）与 `motions`（每个动作的
    // 参数链），以前漏了 `chains` —— 控制台「动作链」一栏永远是空的。
    let chains = dir
        .as_ref()
        .map(|dir| pet::read_chains(dir))
        .unwrap_or_default();
    let motion_chains = dir
        .as_ref()
        .map(|dir| pet::read_motion_chains(dir))
        .unwrap_or_else(|| json!({ "motions": {}, "updatedAt": 0 }));
    Response::ok(json!({
        "ok": true,
        "chains": chains,
        "motions": motion_chains.get("motions").cloned().unwrap_or_else(|| json!({})),
        "updatedAt": motion_chains.get("updatedAt").cloned().unwrap_or(json!(0)),
    }))
}

fn chains_post(root: &Path, body: &[u8]) -> Response {
    let obj = match request_object(body) {
        Ok(map) => map,
        Err(response) => return response,
    };
    let cfg = pet::load_config(root);
    let Some(dir) = model_dir(&cfg) else {
        return Response::ok(json!({ "ok": false, "error": "模型为空或不存在" }));
    };
    // 一份 body 可能同时带两张表：`chains`（动作链整表）与 `motions`（每个动作的参数链）。
    if let Some(chains) = obj.get("chains").and_then(Value::as_array) {
        if let Err(error) = pet::write_chains(&dir, chains) {
            return Response::error("500 Internal Server Error", error);
        }
    }
    if obj.get("motions").is_some_and(Value::is_object) {
        if let Err(error) = pet::write_motion_chains(&dir, &Value::Object(obj.clone())) {
            return Response::error("500 Internal Server Error", error);
        }
    }
    Response::ok(json!({ "ok": true }))
}

// ── proactive / voice / persona ─────────────────────────────────

fn merge_patch(target: &mut Map<String, Value>, patch: &Map<String, Value>) {
    merge_object(target, patch);
}

/// Map Electron's second-based keys onto the v-2 minute-based config (and keep
/// both in the merged object so neither UI loses its fields).
fn proactive_aliases(value: &mut Value) {
    let Some(map) = value.as_object_mut() else {
        return;
    };
    if !map.contains_key("intervalSec") {
        if let Some(minutes) = map.get("intervalMin").and_then(Value::as_u64) {
            map.insert("intervalSec".to_string(), json!(minutes * 60));
        }
    }
    if !map.contains_key("pollSec") {
        if let Some(seconds) = map.get("screenPollSec").cloned() {
            map.insert("pollSec".to_string(), seconds);
        }
    }
    if !map.contains_key("gapSec") {
        if let Some(seconds) = map.get("screenMinGapSec").cloned() {
            map.insert("gapSec".to_string(), seconds);
        }
    }
    if !map.contains_key("diffThreshold") {
        if let Some(diff) = map.get("screenDiff").and_then(Value::as_f64) {
            map.insert("diffThreshold".to_string(), json!(diff / 100.0));
        }
    }
}

fn proactive_get(root: &Path) -> Response {
    let state = load_state(root);
    Response::ok(json!({
        "ok": true,
        "proactive": state.get("proactive").cloned().unwrap_or(Value::Null),
    }))
}

fn proactive_post(root: &Path, body: &[u8]) -> Response {
    let patch = match request_object(body) {
        Ok(map) => map,
        Err(response) => return response,
    };
    let patch_value = Value::Object(patch.clone());
    let mut state = load_state(root);
    let current = state.get("proactive").cloned();
    let normalized = pet::normalize_proactive(current.as_ref(), Some(&patch_value));

    let mut merged = current.unwrap_or_else(|| json!({}));
    if !merged.is_object() {
        merged = json!({});
    }
    if let Some(map) = merged.as_object_mut() {
        merge_patch(map, &patch);
    }
    if let (Some(map), Some(normalized_map)) = (merged.as_object_mut(), normalized.as_object()) {
        merge_patch(map, normalized_map);
    }
    proactive_aliases(&mut merged);

    if let Some(map) = state.as_object_mut() {
        map.insert("proactive".to_string(), merged.clone());
    }
    if let Err(error) = save_state(root, &state) {
        return Response::error("500 Internal Server Error", error);
    }

    // Keep the canonical PetConfig in sync so the display window applies it.
    let mut cfg = pet::load_config(root);
    cfg.extra.insert("proactive".to_string(), merged.clone());
    if let Err(error) = pet::save_config(root, &cfg) {
        return Response::error("500 Internal Server Error", error);
    }

    // Batch 21：把用户开关与节流同步进主动搭话引擎（进程内）。`cooldownSecs` 缺省时
    // 引擎保持自己的默认值（300s），落盘那份 `intervalSec` 仍归 v1 语义。
    if let Some(enabled) = merged.get("enabled").and_then(Value::as_bool) {
        lunac_core::pet_proactive::set_enabled(enabled);
    }
    if let Some(secs) = merged.get("cooldownSecs").and_then(Value::as_u64) {
        lunac_core::pet_proactive::set_cooldown_secs(secs);
    }
    // Slice H1a：免打扰与分场景开关同步进引擎（进程内，不落盘）。
    sync_proactive_flags(&merged);
    // 切片 1：这一次点击就是最新的用户意图，后面不许再被盘上旧值回灌覆盖。
    mark_proactive_hydrated();

    // 切片 1：顺带回包引擎的实时状态 —— 前端切开关 / 换频次后立刻拿到最新
    // `nextTriggerInSecs` / `cooldownSecs` / `enabled` / `lastFiredAt`，不用等轮询。
    Response::ok(json!({
        "ok": true,
        "proactive": merged,
        "live": json_value(lunac_core::pet_proactive::status_json()),
    }))
}

// ── 主动搭话引擎（Batch 21）───────────────────────────────────────
//
// 三个路由都只读写进程内那张事件表（`lunac_core::pet_proactive`），**不落盘** ——
// 主动搭话是「这一次运行里发生了什么」的短期记忆。`proactive_post` 会把用户的
// `enabled` / `cooldownSecs` 同步进引擎，在那之前引擎用默认值（开 + 300s）。

/// `GET /api/pet/proactive/events` — 最近事件 + 剩余冷却 + pending 标志。
fn proactive_events(root: &Path) -> Response {
    hydrate_proactive_from_disk(root);
    let mut payload = json_value(lunac_core::pet_proactive::status_json());
    // 补充点 #2：告诉控制台倒计时被什么挡住了（否则它只能干卡在 00:00）。
    let dnd_enabled = payload.get("dnd").and_then(Value::as_bool).unwrap_or(false);
    if let Some(map) = payload.as_object_mut() {
        map.insert(
            "blockedReason".to_string(),
            match proactive_blocked_reason(dnd_enabled) {
                Some(reason) => json!(reason),
                None => Value::Null,
            },
        );
    }
    Response::ok(payload)
}

/// 补充点 #2：主动搭话当前被谁拦住（`None` = 没被拦，倒计时照常走）。
///
///   · `typing`：用户正在高频输入 —— 与 `proactive_drain` 用同一个 1500ms 闸，
///     保证「倒计时显示输入避让中」和「drain 真的不消费事件」是同一口径；
///   · `dnd`：勿扰开关开着且系统正处于全屏 / 专注态 —— 判据与引擎里
///     `pet_proactive` 静默延后的那条完全一致（`dnd && affect.dnd >= 0.9`）。
fn proactive_blocked_reason(dnd_enabled: bool) -> Option<&'static str> {
    if lunac_core::pet_perception::is_user_actively_typing(1500) {
        return Some("typing");
    }
    if dnd_enabled && lunac_core::pet_perception::affect_snapshot().dnd >= 0.9 {
        return Some("dnd");
    }
    None
}

/// `POST /api/pet/proactive/test` — 立刻触发一条 `test` 事件（绕开冷却）。
///
/// 返回事件本体，控制台拿到后直接 `dispatchPetMessage({ type: "say", … })`
/// 投到气泡上 —— 端到端测通「事件引擎 → 控制台 → 桌宠窗」。
fn proactive_test(body: &[u8]) -> Response {
    let payload = body_json(body).unwrap_or_else(|_| json!({}));
    let summary = payload
        .get("summary")
        .or_else(|| payload.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("");
    match lunac_core::pet_proactive::record_event("test", summary) {
        Some(event) => Response::ok(json!({ "ok": true, "event": event.to_json() })),
        // `test` 绕开「关闭」与「冷却」两道闸，理论上到不了这里；真到了就如实报，
        // 别假装成功让控制台 dispatch 一条不存在的消息。
        None => Response::ok(json!({ "ok": false, "error": "主动搭话引擎没有响应" })),
    }
}

/// `POST /api/pet/proactive/drain` — 取走尚未投递的事件（并标记已投递）。
///
/// Slice B1：同时带回活体感知的三项旁路数据 —— 0 Token 视线轻瞥目标、键鼠活跃
/// 判定、情感调制快照。原有 `ok` / `events` 字段一字不动。
fn proactive_drain(root: &Path) -> Response {
    // 切片 1：没经过 `main.rs` 的场景（单测 / 热切换）首次读取前也要先把盘上的
    // 频次 / 开关回灌进引擎，否则重启后冷却会退回默认 300s。
    hydrate_proactive_from_disk(root);
    // Slice H1a：当前激活人格若在 `config/pet/personas.json` 里配了 `idleLines`，
    // 取事件之前先把它同步进引擎 —— 换人格后待机台词立刻跟着换。
    if let Some(lines) = active_persona_idle_lines(root) {
        lunac_core::pet_proactive::set_custom_idle_lines(lines);
    }
    // Slice X1：先在**消费之前**判打字心流。打过字时不能再调 `drain_or_idle_json()`：
    // 它会把已到期的真实事件/心跳直接标记为已投递并重置 `last_fired_at`，
    // 事件就这样被下游的 `typingActive` 静静吞掉，停手后还得再等一整轮冷却。
    let typing_active = lunac_core::pet_perception::is_user_actively_typing(1500);
    let mut payload = if typing_active {
        // 只放行手动「测试主动搭话」事件；其余一律原样留在队列里，下一轮再产出。
        let status = json_value(lunac_core::pet_proactive::status_json());
        let pending: Vec<Value> = status
            .get("events")
            .and_then(Value::as_array)
            .map(|events| {
                events
                    .iter()
                    .filter(|event| event.get("delivered").and_then(Value::as_bool) == Some(false))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let only_test = !pending.is_empty()
            && pending
                .iter()
                .all(|event| event.get("kind").and_then(Value::as_str) == Some("test"));
        if only_test {
            json_value(lunac_core::pet_proactive::drain_json())
        } else {
            json!({ "ok": true, "events": Vec::<Value>::new() })
        }
    } else {
        json_value(lunac_core::pet_proactive::drain_or_idle_json())
    };
    if let Some(map) = payload.as_object_mut() {
        // 切片 1：覆层圈选开关（`proactive.overlayHighlight`，缺省开）随载荷回给主进程 ——
        // 主进程据此决定要不要真的画那一圈，关着就一个框也不画。
        let overlay_enabled = load_state(root)
            .get("proactive")
            .and_then(|proactive| proactive.get("overlayHighlight"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        map.insert("overlayEnabled".to_string(), json!(overlay_enabled));
        let glance = match lunac_core::pet_perception::take_pending_glance() {
            Some(command) => command.to_json(),
            None => Value::Null,
        };
        map.insert("glance".to_string(), glance);
        map.insert("typingActive".to_string(), json!(typing_active));
        map.insert(
            "affect".to_string(),
            lunac_core::pet_perception::affect_snapshot().to_json(),
        );
    }
    Response::ok(payload)
}

/// `POST /api/pet/proactive/visibility` — 桌宠窗口可见性开关（Slice B1）。
///
/// 只有 `visible && proactive.enabled` 时后台感知才工作；隐藏即刻深度休眠。
fn proactive_visibility(body: &[u8]) -> Response {
    let payload = body_json(body).unwrap_or_else(|_| json!({}));
    let visible = payload
        .get("visible")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    lunac_core::pet_perception::set_pet_visible(visible);
    if visible {
        lunac_core::pet_perception::ensure_started();
    }
    Response::ok(json!({ "ok": true, "visible": visible }))
}

/// 把 `proactive` 段里的 `dnd` / `scenes` 同步进进程内主动搭话引擎（Slice H1a）。
///
/// `dnd` 只认 bool；`scenes` 只收值为 bool 的键 —— 其余类型一律忽略，别让一份
/// 手改坏的配置把引擎写脏。
fn sync_proactive_flags(value: &Value) {
    if let Some(dnd) = value.get("dnd").and_then(Value::as_bool) {
        lunac_core::pet_proactive::set_dnd(dnd);
        // Slice S1a：专注模式是纯用户开关，感知引擎的勿扰闸与它同源。
        lunac_core::pet_perception::set_focus_dnd_enabled(dnd);
    }
    if let Some(map) = value.get("scenes").and_then(Value::as_object) {
        let scenes: std::collections::HashMap<String, bool> = map
            .iter()
            .filter_map(|(key, flag)| flag.as_bool().map(|on| (key.clone(), on)))
            .collect();
        lunac_core::pet_proactive::set_scenes(scenes);
    }
}

/// 切片 1：进程内引擎是否已经拿到过「权威值」（启动回灌或用户显式下发）。
///
/// 只做一次性闸门：懒回灌不许把 `proactive_post` / `POST config` 刚写进去的
/// 用户意图再盖回盘上那份旧值。
static PROACTIVE_HYDRATED: AtomicBool = AtomicBool::new(false);

fn mark_proactive_hydrated() {
    PROACTIVE_HYDRATED.store(true, Ordering::SeqCst);
}

/// 切片 1：**幂等**回灌 —— 从磁盘把主动反应引擎的开关 / 频次 / 勿扰 / 场景
/// 触发器同步进进程内引擎。daemon 重启后引擎是默认值（开 + 300s），用户选的
/// 「频繁 (2 分钟)」若不回灌，倒计时就会显示成 5 分钟那一档。
///
/// 只在未初始化时真的读盘；`main.rs` 启动时调它，`proactive_events` /
/// `proactive_drain` 也会懒调一次兜底（单测 / 热切换不经过 `main.rs`）。
pub fn hydrate_proactive_from_disk(root: &Path) {
    if PROACTIVE_HYDRATED.swap(true, Ordering::SeqCst) {
        return;
    }
    apply_proactive_from_disk(root);
    // Slice S1a：回灌时把盘上的 `proactive.dnd` 同步给感知引擎的专注勿扰开关
    // （缺字段时保持引擎当前值，与 `sync_proactive_flags` 同口径）。
    if let Some(dnd) = pet::load_config(root)
        .extra
        .get("proactive")
        .and_then(|value| value.get("dnd"))
        .and_then(Value::as_bool)
    {
        lunac_core::pet_perception::set_focus_dnd_enabled(dnd);
    }
}

/// 读盘上的 `pet-state.json` **原始文本**（不叠加默认值）—— 只看盘上真有的字段，
/// 免得把 `default_state()` 里的 `enabled: false` 当成用户的选择。
fn read_raw_state(root: &Path) -> Option<Value> {
    let text = read_state_text(root)?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value.is_object().then_some(value)
}

/// 回灌本体：canonical `lunac.pet.v1.json` 的 `proactive` 段优先，旧
/// `pet-state.json` 的 `proactive` 段补缺，最后用顶层 `proactiveCooldownSecs` /
/// `proactiveEnabled` 兜底。缺字段一律**不动**引擎当前值。
fn apply_proactive_from_disk(root: &Path) {
    let cfg = pet::load_config(root);
    let canonical = cfg
        .extra
        .get("proactive")
        .filter(|value| value.is_object())
        .cloned();
    let legacy = read_raw_state(root)
        .and_then(|state| state.get("proactive").cloned())
        .filter(|value| value.is_object());
    let pick = |key: &str| -> Option<Value> {
        canonical
            .as_ref()
            .and_then(|value| value.get(key))
            .or_else(|| legacy.as_ref().and_then(|value| value.get(key)))
            .cloned()
    };
    let enabled = pick("enabled")
        .and_then(|value| value.as_bool())
        .or_else(|| cfg.extra.get("proactiveEnabled").and_then(Value::as_bool));
    if let Some(enabled) = enabled {
        lunac_core::pet_proactive::set_enabled(enabled);
        if enabled {
            // 主动反应开着就把低功耗感知线程一起拉起来（隐藏态仍深睡）。
            lunac_core::pet_perception::ensure_started();
        }
    }
    let secs = pick("cooldownSecs")
        .and_then(|value| value.as_u64())
        .or_else(|| cfg.extra.get("proactiveCooldownSecs").and_then(Value::as_u64))
        .or_else(|| pick("intervalSec").and_then(|value| value.as_u64()));
    if let Some(secs) = secs {
        lunac_core::pet_proactive::set_cooldown_secs(secs);
    }
    // 勿扰 / 场景触发器：旧 state 段先落，canonical 段后落（后者优先）。
    for source in [legacy.as_ref(), canonical.as_ref()] {
        if let Some(source) = source {
            sync_proactive_flags(source);
        }
    }
}

/// 当前激活桌宠人格自定义的待机台词（`config/pet/personas.json` 的 `idleLines`）。
///
/// 返回 `None` 表示人格库读不到 / 找不到激活人格（此时不动引擎里的台词）；
/// 返回 `Some(vec![])` 表示这个人格没配台词 —— 显式清空，别留着上一个人格的。
fn active_persona_idle_lines(root: &Path) -> Option<Vec<String>> {
    let path = root.join("config").join("pet").join("personas.json");
    let raw = std::fs::read_to_string(path).ok()?;
    let store: Value = serde_json::from_str(&raw).ok()?;
    let items = store.get("personas").and_then(Value::as_array)?;
    let state = load_state(root);
    let active = state["persona"]["activePetPersonaId"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    let persona = if active.is_empty() {
        items.first()?
    } else {
        items
            .iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(active.as_str()))?
    };
    let lines: Vec<String> = persona
        .get("idleLines")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(lines)
}

/// `POST /api/pet/voice/speak` — 桌宠气泡「念出来」（Slice H1a）。
///
/// 走 `pet_voice::speak_json` 这个唯一入口（合成 + 播放都在后台线程，立即返回）。
/// 总开关关着时不当作错误：回 `{ ok: false, skipped: true, error: "语音朗读已关闭" }`，
/// 让调用方安静跳过，不在控制台弹红字。
fn voice_speak(root: &Path, body: &[u8]) -> Response {
    let payload = body_json(body).unwrap_or_else(|_| json!({}));
    let text = payload
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        return Response::ok(json!({ "ok": false, "error": "没有要朗读的文本" }));
    }
    if !pet_voice::load(root).enabled {
        return Response::ok(json!({ "ok": false, "skipped": true, "error": "语音朗读已关闭" }));
    }
    let raw = pet_voice::speak_json(root, &text);
    Response::ok(
        serde_json::from_str::<Value>(&raw)
            .unwrap_or_else(|_| json!({ "ok": false, "error": "语音服务没有返回有效结果" })),
    )
}

/// `POST /api/pet/persona` — 保存 `persona` 段；激活人格换了就顺手重置 `pet` 槽位。
///
/// 桌宠槽位是常驻进程：人格换了却留着上一轮的上下文 ⇒ 语气、称呼、专属记忆全是
/// 旧人格的。停掉槽位后，下一句会以干净上下文 + 新人格（含新记忆文件）重新开始。
fn persona_post(root: &Path, body: &[u8]) -> Response {
    let state = load_state(root);
    let previous = state["persona"]["activePetPersonaId"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    let response = patch_state_section(root, "persona", body);
    let saved = serde_json::from_str::<Value>(&response.body)
        .ok()
        .and_then(|value| value.get("ok").and_then(Value::as_bool))
        .unwrap_or(false);
    let incoming = body_json(body)
        .unwrap_or_else(|_| json!({}))
        .get("activePetPersonaId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if saved && !incoming.is_empty() && incoming != previous {
        // 只有落盘成功、且确实是换了一个人格时才停 —— 重复保存同一个 id 不该打断对话。
        if lunac_core::agent::running_slot(lunac_core::agent::SLOT_PET) {
            lunac_core::agent::stop_slot(lunac_core::agent::SLOT_PET);
        }
    }
    response
}

fn patch_state_section(root: &Path, section: &str, body: &[u8]) -> Response {
    let patch = match request_object(body) {
        Ok(map) => map,
        Err(response) => return response,
    };
    let mut state = load_state(root);
    let Some(target) = state.get_mut(section).and_then(Value::as_object_mut) else {
        return Response::error("500 Internal Server Error", "pet state is corrupt");
    };
    merge_patch(target, &patch);
    if let Err(error) = save_state(root, &state) {
        return Response::error("500 Internal Server Error", error);
    }
    Response::ok(json!({ "ok": true, section: state[section].clone() }))
}

/// `POST /api/pet/voice/service` — start / stop / preview for the GPT-SoVITS
/// speech service. ZipVoice / Edge 没有常驻服务，试听直接合成。
///
/// 控制台把语音页的字段一并送上来（`endpoint` / `refAudio` / `refText` / …）：
/// 先落到 `config/pet/voice.json`（`pet_voice` 的唯一配置源），再用它拉起 / 试听。
fn voice_service(root: &Path, body: &[u8]) -> Response {
    let payload = body_json(body).unwrap_or_else(|_| json!({}));
    let action = payload
        .get("action")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| "status".to_string());
    let patch = voice_config_patch(&payload);
    if patch.as_object().map(|map| !map.is_empty()).unwrap_or(false) {
        let _ = pet_voice::set_json(root, &patch.to_string());
    }
    let parse = |raw: String| serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    let status = parse(pet_voice::status_json(root));
    match action.as_str() {
        "start" | "preview" => {
            // ZipVoice-Distill 是按需无头 CLI、Edge 走系统语音：两者都没有常驻服务，
            // 试听不该被「先拉起 gsv_server」这一步挡死。
            let engine = status
                .get("engine")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let headless = engine == pet_voice::ENGINE_ZIPVOICE || engine == "edge-tts";
            let started = if headless {
                json!({ "ok": true, "already": true })
            } else {
                parse(pet_voice::start_service_json(root))
            };
            let ok = started.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let already = started.get("already").and_then(Value::as_bool).unwrap_or(false);
            let queued = started.get("queued").and_then(Value::as_bool).unwrap_or(false);
            let message = if !ok {
                "语音服务启动失败，请检查 GPT-SoVITS 运行包与端口配置"
            } else if action == "preview" {
                "正在试听语音"
            } else if already {
                "语音服务已在运行"
            } else {
                "正在启动语音服务"
            };
            let mut response = json!({
                "ok": ok,
                "running": ok && (already || queued),
                "message": message,
                "error": started.get("error").cloned().unwrap_or(Value::Null),
                "status": status,
            });
            if ok && action == "preview" {
                // Slice S4a：试听走 `speak_preview_json`（绕过 `enabled` 总开关），
                // 并把真实失败原因透给用户 —— 旧实现固定回「正在试听语音」，
                // 把「参考音频未导入 / 语音包未就绪 / 服务未连通」全盖掉了。
                let spoke = parse(pet_voice::speak_preview_json(root, "你好，我是你的桌宠。"));
                if spoke.get("ok") == Some(&Value::Bool(false)) {
                    response["ok"] = json!(false);
                    response["message"] = spoke["error"].clone();
                }
                response["speak"] = spoke;
            }
            Response::ok(response)
        }
        "stop" => {
            let stopped = parse(pet_voice::stop_service_json());
            let ok = stopped.get("ok").and_then(Value::as_bool).unwrap_or(false);
            Response::ok(json!({
                "ok": ok,
                "running": false,
                "message": if ok { "已停止语音服务" } else { "语音服务未能停止" },
                "status": status,
            }))
        }
        // `status` (and anything unknown) degrades to a read-only report.
        _ => {
            let running = status
                .get("serverReady")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let message = match status.get("reason").and_then(Value::as_str).unwrap_or("") {
                "ready" => "GPT-SoVITS 已就绪",
                "model_missing" => "缺少语音运行包，请先下载 GPT-SoVITS",
                "gsv_server_unreachable" => "语音服务未连通，可点「启动」重试",
                "no_reference" | "reference_missing" | "no_reference_text" => {
                    "请先导入参考音色与对应文本"
                }
                _ => "",
            };
            Response::ok(json!({
                "ok": true,
                "running": running,
                "message": message,
                "status": status,
            }))
        }
    }
}

/// 控制台语音页字段 → `pet_voice` 配置键（单一来源：`config/pet/voice.json`）。
fn voice_config_patch(value: &Value) -> Value {
    let Some(obj) = value.as_object() else {
        return json!({});
    };
    let mut patch = Map::new();
    let copy = |patch: &mut Map<String, Value>, targets: &[&str], key: &str| {
        if let Some(found) = targets.iter().find_map(|name| obj.get(*name)) {
            if !found.is_null() {
                patch.insert(key.to_string(), found.clone());
            }
        }
    };
    copy(&mut patch, &["enabled"], "enabled");
    copy(&mut patch, &["engine"], "engine");
    copy(&mut patch, &["endpoint", "serverUrl"], "serverUrl");
    copy(&mut patch, &["refAudio", "referenceAudio"], "referenceAudio");
    copy(&mut patch, &["refText", "referenceText"], "referenceText");
    copy(&mut patch, &["steps", "sampleSteps"], "sampleSteps");
    copy(&mut patch, &["language", "textLang"], "textLang");
    copy(&mut patch, &["device"], "device");
    copy(&mut patch, &["autostart", "autoStart"], "autoStart");
    copy(&mut patch, &["rate", "speed"], "speed");
    copy(&mut patch, &["volume"], "volume");
    Value::Object(patch)
}

fn voice_status(root: &Path) -> Value {
    serde_json::from_str::<Value>(&pet_voice::status_json(root)).unwrap_or(Value::Null)
}

fn voice_get(root: &Path) -> Response {
    let state = load_state(root);
    Response::ok(json!({
        "ok": true,
        "voice": state["voice"].clone(),
        "status": voice_status(root),
    }))
}

/// 保存语音页设置：写 `pet_voice` 唯一配置源，同时同步旧 `pet-state.json` 的 voice 段。
fn voice_post(root: &Path, body: &[u8]) -> Response {
    let patch = match request_object(body) {
        Ok(map) => Value::Object(map),
        Err(response) => return response,
    };
    let mapped = voice_config_patch(&patch);
    let saved = if mapped.as_object().map(|map| !map.is_empty()).unwrap_or(false) {
        let parsed: Value = serde_json::from_str(&pet_voice::set_json(root, &mapped.to_string()))
            .unwrap_or(Value::Null);
        if parsed.get("ok") == Some(&Value::Bool(false)) {
            return Response::ok(json!({ "ok": false, "error": parsed["error"] }));
        }
        true
    } else {
        false
    };
    let legacy = patch_state_section(root, "voice", body);
    if legacy.status != "200 OK" {
        return legacy;
    }
    Response::ok(json!({
        "ok": true,
        "saved": saved,
        "status": voice_status(root),
    }))
}

/// ZipVoice-Distill (INT8) 语音包（sherpa-onnx releases，约 104 MB，自带 `lexicon.txt`，纯 CPU · 0 显存）。
const ZIPVOICE_ARCHIVE_NAME: &str = "sherpa-onnx-zipvoice-distill-int8-zh-en-emilia.tar.bz2";
const ZIPVOICE_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/sherpa-onnx-zipvoice-distill-int8-zh-en-emilia.tar.bz2";
const ZIPVOICE_URL_MIRROR: &str = "https://gh-proxy.com/https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/sherpa-onnx-zipvoice-distill-int8-zh-en-emilia.tar.bz2";
/// 声码器 `vocos_24khz.onnx`（模型包里若没带就单独补一份）。
const ZIPVOICE_VOCODER_ARCHIVE_NAME: &str = "vocos_24khz.onnx";
const ZIPVOICE_VOCODER_URL: &str =
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/vocoder-models/vocos_24khz.onnx";
const ZIPVOICE_VOCODER_URL_MIRROR: &str =
    "https://gh-proxy.com/https://github.com/k2-fsa/sherpa-onnx/releases/download/vocoder-models/vocos_24khz.onnx";
/// ZipVoice 无头 CLI 的 Windows 运行库（`sherpa-onnx-offline-tts.exe` + `onnxruntime.dll`，
/// 约 20 MB）。模型包里**没有** exe —— 缺它就得单独下这一包。
const ZIPVOICE_RUNTIME_ARCHIVE_NAME: &str =
    "sherpa-onnx-v1.13.8-win-x64-shared-MD-Release.tar.bz2";
const ZIPVOICE_RUNTIME_URL: &str =
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.13.8/sherpa-onnx-v1.13.8-win-x64-shared-MD-Release.tar.bz2";
const ZIPVOICE_RUNTIME_URL_MIRROR: &str =
    "https://gh-proxy.com/https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.13.8/sherpa-onnx-v1.13.8-win-x64-shared-MD-Release.tar.bz2";
/// ZipVoice 模型包缺哪一块（encoder / decoder / tokens / vocoder）+ 是否缺运行库。
///
/// 两者是两个独立发布物：已经下过模型的用户只需要补运行库（反之亦然）。
fn zipvoice_download(
    root: &Path,
    target_dir: &Path,
    mirror: &str,
) -> Response {
    let assets = pet_voice::detect_zipvoice_assets(target_dir);
    let need_runtime = assets.exe.is_none();
    let need_model =
        assets.encoder.is_none() || assets.decoder.is_none() || assets.tokens.is_none();
    let need_vocoder = assets.vocoder.is_none();
    if !need_runtime && !need_model && !need_vocoder {
        return Response::ok(json!({
            "ok": false,
            "error": "ZipVoice 模型与 sherpa-onnx 运行库都已就绪，无需下载",
        }));
    }
    let model_url = if mirror == "hf-mirror" {
        ZIPVOICE_URL_MIRROR
    } else {
        ZIPVOICE_URL
    };
    let runtime_url = if mirror == "hf-mirror" {
        ZIPVOICE_RUNTIME_URL_MIRROR
    } else {
        ZIPVOICE_RUNTIME_URL
    };
    let vocoder_url = if mirror == "hf-mirror" {
        ZIPVOICE_VOCODER_URL_MIRROR
    } else {
        ZIPVOICE_VOCODER_URL
    };
    let mut jobs: Vec<(&str, &str, &str)> = Vec::new();
    if need_runtime {
        jobs.push(("runtime", runtime_url, ZIPVOICE_RUNTIME_ARCHIVE_NAME));
    }
    if need_model {
        jobs.push(("model", model_url, ZIPVOICE_ARCHIVE_NAME));
    }
    if need_vocoder {
        jobs.push(("vocoder", vocoder_url, ZIPVOICE_VOCODER_ARCHIVE_NAME));
    }
    let dir_str = target_dir.to_string_lossy().to_string();
    let mut started: Vec<(String, String)> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for (kind, url, name) in &jobs {
        match lunac_core::download_hub::start_download(
            root,
            url,
            Some(name),
            Some(&dir_str),
            "pet",
        ) {
            Ok(id) => started.push(((*kind).to_string(), id)),
            Err(err) => errors.push(format!("{name}：{err}")),
        }
    }
    if started.is_empty() {
        return Response::ok(json!({ "ok": false, "error": errors.join("；") }));
    }
    // 主任务：模型包优先（两个都入队时它排在后但更重要），没有模型包就用运行库的 id。
    let primary = started
        .iter()
        .find(|(kind, _)| kind == "model")
        .or_else(|| started.first())
        .map(|(_, id)| id.clone())
        .unwrap_or_default();
    let primary_url = if need_model {
        model_url
    } else if need_runtime {
        runtime_url
    } else {
        vocoder_url
    };
    Response::ok(json!({
        "ok": true,
        "id": primary,
        "ids": started.iter().map(|(_, id)| id.clone()).collect::<Vec<_>>(),
        "url": primary_url,
        "saveDir": dir_str,
        "modelQueued": need_model,
        "runtimeQueued": need_runtime,
        "vocoderQueued": need_vocoder,
    }))
}

/// `POST /api/pet/voice/download` — 8 线程并发下载语音运行包，直接进入统一下载中心
/// （支持镜像源 + 系统代理）。`engine` 决定下哪一个：ZipVoice-Distill (INT8) 或
/// GPT-SoVITS (GSV.CPP) 一体包；`url` 覆盖一切（自定义地址）。
fn voice_download(root: &Path, body: &[u8]) -> Response {
    let payload = match request_object(body) {
        Ok(map) => Value::Object(map),
        Err(response) => return response,
    };
    let mirror = payload
        .get("mirror")
        .and_then(Value::as_str)
        .unwrap_or("hf")
        .trim();
    let custom_url = payload
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cfg = pet_voice::load(root);
    let engine = payload
        .get("engine")
        .and_then(Value::as_str)
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| cfg.engine.to_ascii_lowercase());
    let is_zipvoice = matches!(
        engine.as_str(),
        pet_voice::ENGINE_ZIPVOICE | "zipvoice-distill" | "zipvoice_distill"
    );
    // ZipVoice 没有自定义地址时走「缺什么补什么」：模型包和运行库可以分两次下。
    if is_zipvoice && custom_url.is_none() {
        let target_dir = pet_voice::zipvoice_dir(root, &cfg);
        return zipvoice_download(root, &target_dir, mirror);
    }
    let (url, filename, target_dir) = if is_zipvoice {
        let url = if let Some(u) = custom_url {
            u.to_string()
        } else if mirror == "hf-mirror" {
            ZIPVOICE_URL_MIRROR.to_string()
        } else {
            ZIPVOICE_URL.to_string()
        };
        (
            url,
            ZIPVOICE_ARCHIVE_NAME.to_string(),
            pet_voice::zipvoice_dir(root, &cfg),
        )
    } else {
        let url = if let Some(u) = custom_url {
            u.to_string()
        } else if mirror == "hf-mirror" {
            "https://hf-mirror.com/KakaruHayate/GSV.CPP/resolve/main/windows/GSV.CPP-win64-0.1.0.zip"
                .to_string()
        } else {
            "https://huggingface.co/KakaruHayate/GSV.CPP/resolve/main/windows/GSV.CPP-win64-0.1.0.zip"
                .to_string()
        };
        (
            url,
            "GSV.CPP-win64-0.1.0.zip".to_string(),
            root.join("extensions").join("market").join("pet").join("gsv"),
        )
    };
    let dir_str = target_dir.to_string_lossy().to_string();
    match lunac_core::download_hub::start_download(
        root,
        &url,
        Some(&filename),
        Some(&dir_str),
        "pet",
    ) {
        Ok(id) => Response::ok(json!({
            "ok": true,
            "id": id,
            "url": url,
            "saveDir": dir_str,
        })),
        Err(err) => Response::ok(json!({ "ok": false, "error": err })),
    }
}

/// `POST /api/pet/voice/download/pause` — 暂停桌宠语音引擎下载（保持连接可续传）。
fn voice_download_pause() -> Response {
    let count = lunac_core::download_hub::pause_download();
    Response::ok(json!({ "ok": true, "paused": count }))
}

/// `POST /api/pet/voice/download/resume` — 继续已暂停的桌宠语音引擎下载。
fn voice_download_resume() -> Response {
    let count = lunac_core::download_hub::resume_download();
    Response::ok(json!({ "ok": true, "resumed": count }))
}

/// `POST /api/pet/voice/import-zip` — 后台流式解压本地语音包到当前引擎的资产目录
/// （gsv 或 zipvoice）。
///
/// 入参可用 `zipPath` 或 `archivePath` 指定包；两者都没有时自动选用目标目录下
/// 扫描到的完整包（与 `/api/pet/status` 的 `archivePath` 同一套判定）。
fn voice_import_zip(root: &Path, body: &[u8]) -> Response {
    let payload = match request_object(body) {
        Ok(map) => Value::Object(map),
        Err(response) => return response,
    };
    let requested = ["zipPath", "archivePath"]
        .iter()
        .find_map(|key| payload.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cfg = pet_voice::load(root);
    // ZipVoice 的资产在 `extensions/market/pet/zipvoice`，gsv 在 `.../gsv`：
    // 解压目标与「自动选包」都得跟着当前引擎走。
    let is_zipvoice = cfg.engine == pet_voice::ENGINE_ZIPVOICE;
    let target_dir = if is_zipvoice {
        pet_voice::zipvoice_dir(root, &cfg)
    } else {
        root.join("extensions").join("market").join("pet").join("gsv")
    };
    let zip_path = match requested {
        Some(path) => PathBuf::from(path),
        None => {
            let found = if is_zipvoice {
                pet_voice::find_zipvoice_archive(&target_dir)
            } else {
                pet_voice::find_archive(&target_dir)
            };
            match found {
                Some(archive) => archive.path,
                None => {
                    return Response::ok(
                        json!({ "ok": false, "error": "请先选择本地压缩包（.zip）" }),
                    )
                }
            }
        }
    };
    if !zip_path.is_file() {
        return Response::ok(json!({ "ok": false, "error": "所选压缩包文件不存在" }));
    }
    if let Err(err) = std::fs::create_dir_all(&target_dir) {
        return Response::ok(json!({ "ok": false, "error": format!("创建目标目录失败：{err}") }));
    }
    match pet_voice::start_extract(&zip_path, &target_dir) {
        Ok(()) => Response::ok(json!({
            "ok": true,
            "started": true,
            "saveDir": target_dir.to_string_lossy(),
            "archivePath": zip_path.to_string_lossy(),
            "status": voice_status(root),
        })),
        Err(err) => Response::ok(json!({ "ok": false, "error": err })),
    }
}

// ── Live2D asset server ─────────────────────────────────────────

const HOST_SHIM_TEMPLATE: &str = r#"<script>
(function(){
  var TOKEN = __TOKEN__;
  function petUrl(url){
    try {
      var u = new URL(url, location.href);
      return u.origin === location.origin &&
        (u.pathname.indexOf('/api/pet/') === 0 || u.pathname.indexOf('/api/agent/pet/') === 0);
    } catch (e) { return false; }
  }
  function tokenQuery(url){
    if (!TOKEN) return url;
    try {
      if (!petUrl(url)) return url;
      var u = new URL(url, location.href);
      if (!u.searchParams.get('token')) u.searchParams.set('token', TOKEN);
      return u.toString();
    } catch (e) { return url; }
  }
  window.__LUNAC_TOKEN_QS__ = TOKEN ? '?token=' + encodeURIComponent(TOKEN) : '';
  var nativeFetch = window.fetch ? window.fetch.bind(window) : null;
  window.fetch = function(input, init){
    try {
      if (typeof input === 'string') input = tokenQuery(input);
      else if (input && typeof input === 'object' && input.url) {
        var rewritten = tokenQuery(input.url);
        if (rewritten !== input.url) input = new Request(rewritten, input);
      }
    } catch (e) {}
    return nativeFetch ? nativeFetch(input, init) : Promise.reject(new Error('fetch unavailable'));
  };
  var listeners = [];
  window.chrome = window.chrome || {};
  var webview = window.chrome.webview = window.chrome.webview || {};
  if (!webview.addEventListener) {
    webview.addEventListener = function(type, fn){
      if (type === 'message' && typeof fn === 'function') listeners.push(fn);
    };
    webview.removeEventListener = function(type, fn){
      var i = listeners.indexOf(fn);
      if (i >= 0) listeners.splice(i, 1);
    };
  }
  function dispatch(data){
    listeners.slice().forEach(function(fn){ try { fn({ data: data }); } catch (e) {} });
  }
  window.__lunacPetApplyConfig = function(config){ dispatch({ type: 'apply', config: config }); };
  window.__lunacPetDispatchMessage = dispatch;
  if (!webview.postMessage) {
    webview.postMessage = function(message){
      try {
        if (typeof window.__lunacPetHostEvent === 'function') window.__lunacPetHostEvent(message);
      } catch (e) {}
    };
  }
  function wrapConvertFileSrc(){
    try {
      var internals = window.__TAURI_INTERNALS__;
      if (!internals || internals.__lunacTokenWrapped) return;
      var original = internals.convertFileSrc;
      if (typeof original !== 'function') return;
      internals.convertFileSrc = function(path){ return tokenQuery(original(path)); };
      internals.__lunacTokenWrapped = true;
    } catch (e) {}
  }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', wrapConvertFileSrc);
  setTimeout(wrapConvertFileSrc, 0);
  setTimeout(wrapConvertFileSrc, 500);
})();
</script>
"#;

fn build_shim(token: &str) -> String {
    let token_js = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_string());
    HOST_SHIM_TEMPLATE.replace("__TOKEN__", &token_js)
}

fn build_host_html(token: &str) -> String {
    // `host.html` hard-codes `https://lunac.pet/...` (the WebView2 custom
    // origin). Re-root those to this daemon so the same page works in an
    // Electron BrowserWindow with no WebView2.
    let mut html = pet::HOST_HTML.replace("https://lunac.pet/", "/api/pet/");
    let token_query = if token.is_empty() {
        String::new()
    } else {
        let encoded: String =
            url::form_urlencoded::byte_serialize(token.as_bytes()).collect();
        format!("?token={encoded}")
    };
    if !token_query.is_empty() {
        html = html.replace(
            "/api/pet/engine/live2dcubismcore.min.js",
            &format!("/api/pet/engine/live2dcubismcore.min.js{token_query}"),
        );
        html = html.replace(
            "/api/pet/engine/live2d-engine.js",
            &format!("/api/pet/engine/live2d-engine.js{token_query}"),
        );
    }
    // `fsUrl()` builds `/api/pet/fs/<hex>` at runtime (including for `<img>`
    // texture loads that never pass through `fetch`), so append the token there.
    let token_literal =
        serde_json::to_string(&token_query).unwrap_or_else(|_| "\"\"".to_string());
    html = html.replace(
        "return '/api/pet/fs/' + out;",
        &format!("return '/api/pet/fs/' + out + {token_literal};"),
    );

    let shim = build_shim(token);
    match html.find("</head>") {
        Some(position) => {
            html.insert_str(position, &shim);
            html
        }
        None => {
            html.insert_str(0, &shim);
            html
        }
    }
}

fn host_html(target: &str) -> Response {
    let token = query_param(target, "token").unwrap_or_default();
    Response::bytes(
        "200 OK",
        "text/html; charset=utf-8",
        build_host_html(&token).into_bytes(),
    )
}

fn forbidden() -> Response {
    Response::bytes(
        "403 Forbidden",
        "text/plain; charset=utf-8",
        b"forbidden".to_vec(),
    )
}

fn text_not_found() -> Response {
    Response::bytes(
        "404 Not Found",
        "text/plain; charset=utf-8",
        b"not found".to_vec(),
    )
}

fn engine_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![
        root.join("extensions")
            .join("market")
            .join("pet")
            .join("engine"),
        root.join("plugins").join("pet").join("engine"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            dirs.push(dir.join("..").join("..").join("pet").join("engine"));
            dirs.push(
                dir.join("..")
                    .join("..")
                    .join("..")
                    .join("release")
                    .join("ext-plugins")
                    .join("pet")
                    .join("engine"),
            );
        }
    }
    dirs
}

fn engine_asset(root: &Path, rest: &str) -> Response {
    let mut missing: Option<PathBuf> = None;
    for dir in engine_dirs(root) {
        match pet::safe_engine_asset(&dir, rest) {
            Ok(file) => {
                return match std::fs::read(&file) {
                    Ok(bytes) => Response::bytes("200 OK", pet::mime_of(&file), bytes),
                    Err(_) => text_not_found(),
                };
            }
            Err(pet::EngineAssetError::Traversal) => return forbidden(),
            Err(pet::EngineAssetError::Missing) => {
                if missing.is_none() {
                    missing = Some(dir.join(rest));
                }
            }
        }
    }
    let hint = missing
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    Response::bytes(
        "404 Not Found",
        "text/plain; charset=utf-8",
        format!("engine asset not found: {rest} (expected at {hint})").into_bytes(),
    )
}

fn fs_asset(root: &Path, hex: &str) -> Response {
    let Some(file) = pet::decode_fs_path(hex) else {
        return forbidden();
    };
    let cfg = pet::load_config(root);
    if !pet::path_allowed(&cfg, &file) {
        return forbidden();
    }
    match std::fs::read(&file) {
        Ok(bytes) => Response::bytes(
            "200 OK",
            pet::mime_of(&file),
            pet::normalize_exp3_parameter_keys(&file, bytes),
        ),
        Err(_) => text_not_found(),
    }
}

// ── dispatch ────────────────────────────────────────────────────

// ── 切片 2：穿透态 Alt+右键 全局鼠标钩子（按需启停 + 零冲突矩形命中）──

/// `POST /api/pet/mouse-hook`：按需启停 Rust 侧 `WH_MOUSE_LL` 钩子并同步桌宠物理边界。
///
/// - `bounds`：桌宠窗物理像素矩形（`x` / `y` / `w` / `h`）；钩子只在这个矩形内吞
///   `Alt + 右键`，矩形外原样放行。
/// - `enabled`：`true` 装钩子、`false` 卸载并把边界清空（平时 0 钩子、0 占用）。
fn mouse_hook_post(body: &[u8]) -> Response {
    let patch = if body.is_empty() {
        Map::new()
    } else {
        match request_object(body) {
            Ok(map) => map,
            Err(response) => return response,
        }
    };
    if let Some(bounds) = patch.get("bounds").and_then(Value::as_object) {
        let read = |key: &str| -> i32 {
            bounds
                .get(key)
                .and_then(Value::as_f64)
                .map(|value| value.round() as i32)
                .unwrap_or(0)
        };
        lunac_core::mouse_hook::set_pet_bounds(read("x"), read("y"), read("w"), read("h"));
    }
    if let Some(enabled) = patch.get("enabled").and_then(Value::as_bool) {
        lunac_core::mouse_hook::watch(enabled);
        if !enabled {
            lunac_core::mouse_hook::clear_pet_bounds();
        }
    }
    Response::ok(json!({ "ok": true }))
}

/// `GET|POST /api/pet/mouse-hook/poll`：取走一次待消费的 `Alt + 右键` 命中（物理坐标）。
fn mouse_hook_poll() -> Response {
    let event = match lunac_core::mouse_hook::take_pending_alt_rclick() {
        Some((x, y)) => json!({ "x": x, "y": y }),
        None => Value::Null,
    };
    Response::ok(json!({ "ok": true, "event": event }))
}

// ── 真看屏 ROI WinRT OCR（Slice S1a）──────────────────────────────

/// 单次 ROI 识别摘录的字数上限（按 Unicode 标量计，喂给主动搭话够用且不烧上下文）。
const CAPTURE_EXCERPT_MAX_CHARS: usize = 260;
/// ROI 单边像素上限（与 `screenshot_native` 的坏参数护栏同口径）。
const CAPTURE_RECT_MAX_SIDE: i64 = 16_384;

/// 当前 unix 毫秒（建议池条目的 id / createdAtMs 用）。
fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// 解析可选 `{ "rect": { "x", "y", "w", "h" } }`：宽高必须同时 `> 0`，
/// 否则返回 `None`（交给 Win32 侧取光标所在显示器）。
fn parse_capture_rect_value(value: Option<&Value>) -> Option<(i32, i32, i32, i32)> {
    let rect = value?;
    let coord = |key: &str| rect.get(key).and_then(Value::as_i64).unwrap_or(0);
    let w = coord("w").min(CAPTURE_RECT_MAX_SIDE);
    let h = coord("h").min(CAPTURE_RECT_MAX_SIDE);
    if w <= 0 || h <= 0 {
        return None;
    }
    let clamp_i32 = |raw: i64| raw.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    Some((clamp_i32(coord("x")), clamp_i32(coord("y")), w as i32, h as i32))
}

/// OCR 行清洗：压缩空白、丢掉纯符号噪点、行级去重，最后截到字数上限。
fn clean_ocr_excerpt(lines: &[String]) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut total = 0usize;
    for raw in lines {
        let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() || !line.chars().any(|ch| ch.is_alphanumeric()) {
            continue;
        }
        if kept.iter().any(|existing| existing == &line) {
            continue;
        }
        total += line.chars().count();
        kept.push(line);
        if total >= CAPTURE_EXCERPT_MAX_CHARS {
            break;
        }
    }
    kept.join("\n")
        .chars()
        .take(CAPTURE_EXCERPT_MAX_CHARS)
        .collect()
}

/// `POST /api/pet/context/capture` — 真看屏 ROI WinRT OCR 采集。
///
/// 请求体可带 `{ "rect": { "x", "y", "w", "h" } }`（物理像素，缺省取光标所在显示器）。
/// 抓屏复用 `screenshot_native` 的 `GET /api/tools/screenshot/capture`（原生 BitBlt），
/// BMP 落临时文件后交给 `lunac_core::ocr::recognize_image`（本地 WinRT，0 Token），
/// 临时文件用完立刻删除。任何失败都静默回空摘录，绝不打断主动链路。
fn context_capture(root: &Path, body: &[u8]) -> Response {
    let empty = || Response::ok(json!({ "ok": true, "ocrExcerpt": "", "charCount": 0 }));
    let payload = body_json(body).unwrap_or_else(|_| json!({}));
    let target = match parse_capture_rect_value(payload.get("rect")) {
        Some((x, y, w, h)) => {
            format!("/api/pet/context/capture?x={x}&y={y}&w={w}&h={h}")
        }
        None => "/api/pet/context/capture".to_string(),
    };
    let captured = super::screenshot_native::dispatch(root, "GET", "capture", &target, &[]);
    let Some(bmp) = captured.binary.filter(|bytes| !bytes.is_empty()) else {
        return empty();
    };
    let tmp = std::env::temp_dir().join(format!(
        "lunac-pet-roi-{}-{}.bmp",
        std::process::id(),
        unix_millis()
    ));
    if std::fs::write(&tmp, &bmp).is_err() {
        return empty();
    }
    let recognized = lunac_core::ocr::recognize_image(root, &tmp.display().to_string(), "chs");
    let _ = std::fs::remove_file(&tmp);
    let excerpt = match recognized {
        Ok(lines) => clean_ocr_excerpt(&lines),
        Err(_) => String::new(),
    };
    let char_count = excerpt.chars().count();
    Response::ok(json!({
        "ok": true,
        "ocrExcerpt": excerpt,
        "charCount": char_count,
    }))
}

// ── 桌宠人格提示词自举建议池（Slice S1a）──────────────────────────

/// 待审建议池路径：`<root>/state/pet-persona-suggestions.json`（无 BOM UTF-8）。
fn persona_suggestions_path(root: &Path) -> PathBuf {
    root.join("state").join("pet-persona-suggestions.json")
}

fn load_persona_suggestions(root: &Path) -> Vec<Value> {
    std::fs::read_to_string(persona_suggestions_path(root))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|value| {
            value
                .get("suggestions")
                .and_then(Value::as_array)
                .cloned()
        })
        .unwrap_or_default()
}

fn save_persona_suggestions(root: &Path, items: &[Value]) -> Result<(), String> {
    let path = persona_suggestions_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("创建目录失败：{error}"))?;
    }
    let text = serde_json::to_string_pretty(&json!({ "suggestions": items }))
        .map_err(|error| format!("序列化失败：{error}"))?;
    std::fs::write(&path, text).map_err(|error| format!("写入失败：{error}"))
}

/// `GET /api/pet/persona/suggestions[?personaId=<id>]` — 待审建议列表。
fn persona_suggestions_get(root: &Path, target: &str) -> Response {
    let filter = query_param(target, "personaId").unwrap_or_default();
    let filter = filter.trim();
    let suggestions: Vec<Value> = load_persona_suggestions(root)
        .into_iter()
        .filter(|item| {
            filter.is_empty()
                || item.get("personaId").and_then(Value::as_str) == Some(filter)
        })
        .collect();
    Response::ok(json!({ "ok": true, "suggestions": suggestions }))
}

/// `POST /api/pet/persona/suggestions/add` — 去重追加一条待审建议（绝不改 personas.json）。
fn persona_suggestions_add(root: &Path, body: &[u8]) -> Response {
    let payload = match request_object(body) {
        Ok(map) => Value::Object(map),
        Err(response) => return response,
    };
    let persona_id = payload
        .get("personaId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let suggestion = payload
        .get("suggestion")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if persona_id.is_empty() || suggestion.is_empty() {
        return Response::error("400 Bad Request", "personaId and suggestion are required");
    }
    let reason = payload
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let mut items = load_persona_suggestions(root);
    if items.iter().any(|item| {
        item.get("personaId").and_then(Value::as_str) == Some(persona_id.as_str())
            && item.get("suggestion").and_then(Value::as_str) == Some(suggestion.as_str())
    }) {
        return Response::ok(json!({
            "ok": true,
            "duplicate": true,
            "suggestions": items,
        }));
    }
    static SUGGESTION_SEQ: AtomicU64 = AtomicU64::new(0);
    let stamp = unix_millis();
    let seq = SUGGESTION_SEQ.fetch_add(1, Ordering::SeqCst);
    items.push(json!({
        "id": format!("pgs-{stamp}-{seq}"),
        "personaId": persona_id,
        "suggestion": suggestion,
        "reason": reason,
        "createdAtMs": stamp,
    }));
    match save_persona_suggestions(root, &items) {
        Ok(()) => Response::ok(json!({
            "ok": true,
            "duplicate": false,
            "suggestions": items,
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

/// `POST /api/pet/persona/suggestions/adopt` — 把建议文本（或用户编辑后的文本）安全
/// 追加到 `config/pet/personas.json` 对应人格的 `prompt` 字段末尾（只改 `prompt`，
/// 不动任何其他字段），并从待审池删除该条。
fn persona_suggestions_adopt(root: &Path, body: &[u8]) -> Response {
    let payload = match request_object(body) {
        Ok(map) => Value::Object(map),
        Err(response) => return response,
    };
    let id = payload
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if id.is_empty() {
        return Response::error("400 Bad Request", "id is required");
    }
    let mut items = load_persona_suggestions(root);
    let Some(position) = items
        .iter()
        .position(|item| item.get("id").and_then(Value::as_str) == Some(id.as_str()))
    else {
        return Response::ok(json!({ "ok": false, "error": "建议不存在或已被处理" }));
    };
    let entry = items[position].clone();
    let persona_id = entry
        .get("personaId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let suggestion = payload
        .get("editedText")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            entry
                .get("suggestion")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        });
    if persona_id.is_empty() || suggestion.is_empty() {
        return Response::ok(json!({ "ok": false, "error": "建议内容为空，无法并入人格提示词" }));
    }

    let path = root.join("config").join("pet").join("personas.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Response::ok(json!({ "ok": false, "error": "找不到人格配置 personas.json" }));
    };
    let Ok(mut store) = serde_json::from_str::<Value>(&raw) else {
        return Response::ok(json!({ "ok": false, "error": "人格配置损坏，无法写入" }));
    };
    let Some(persona) = store
        .get_mut("personas")
        .and_then(Value::as_array_mut)
        .and_then(|personas| {
            personas
                .iter_mut()
                .find(|item| item.get("id").and_then(Value::as_str) == Some(persona_id.as_str()))
        })
    else {
        return Response::ok(json!({ "ok": false, "error": "找不到对应人格" }));
    };
    let Some(object) = persona.as_object_mut() else {
        return Response::ok(json!({ "ok": false, "error": "人格条目格式异常" }));
    };
    let previous = object
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_end()
        .to_string();
    let merged_prompt = if previous.is_empty() {
        suggestion
    } else {
        format!("{previous}\n{suggestion}")
    };
    object.insert("prompt".to_string(), Value::String(merged_prompt.clone()));
    let Ok(text) = serde_json::to_string_pretty(&store) else {
        return Response::ok(json!({ "ok": false, "error": "序列化人格配置失败" }));
    };
    if let Err(error) = std::fs::write(&path, text) {
        return Response::ok(json!({ "ok": false, "error": format!("写入人格配置失败：{error}") }));
    }
    items.remove(position);
    if let Err(error) = save_persona_suggestions(root, &items) {
        return Response::ok(json!({ "ok": false, "error": error }));
    }
    Response::ok(json!({
        "ok": true,
        "personaId": persona_id,
        "prompt": merged_prompt,
        "suggestions": items,
    }))
}

/// `POST /api/pet/persona/suggestions/delete` — 从待审池物理删除该条。
fn persona_suggestions_delete(root: &Path, body: &[u8]) -> Response {
    let payload = match request_object(body) {
        Ok(map) => Value::Object(map),
        Err(response) => return response,
    };
    let id = payload
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if id.is_empty() {
        return Response::error("400 Bad Request", "id is required");
    }
    let mut items = load_persona_suggestions(root);
    let before = items.len();
    items.retain(|item| item.get("id").and_then(Value::as_str) != Some(id.as_str()));
    let removed = before.saturating_sub(items.len());
    match save_persona_suggestions(root, &items) {
        Ok(()) => Response::ok(json!({
            "ok": true,
            "removed": removed,
            "suggestions": items,
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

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
        ("GET", "mouse-hook/poll") | ("POST", "mouse-hook/poll") => mouse_hook_poll(),

        ("GET", "params") => params_get(root),
        ("POST", "params") => params_post(root, body),
        ("GET", "param-aliases") => aliases_get(root),
        ("POST", "param-aliases") => aliases_post(root, body),
        ("GET", "physics-outputs") => physics_outputs(root),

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
        ("POST", "voice") => voice_post(root, body),
        ("POST", "voice/service") => voice_service(root, body),
        ("POST", "voice/download") => voice_download(root, body),
        ("POST", "voice/download/pause") => voice_download_pause(),
        ("POST", "voice/download/resume") => voice_download_resume(),
        ("POST", "voice/import-zip") => voice_import_zip(root, body),
        ("POST", "voice/speak") => voice_speak(root, body),
        // Slice S1a：真看屏 ROI WinRT OCR 采集（失败静默回空摘录）。
        ("POST", "context/capture") => context_capture(root, body),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "lunac-pet-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn default_state_has_expected_pet_fields() {
        let state = default_state();
        assert_eq!(state["config"]["winW"], 320.0);
        assert_eq!(state["config"]["clickThrough"], false);
        assert_eq!(state["proactive"]["enabled"], false);
        assert_eq!(state["persona"]["startupHotkeyResume"], true);
    }

    #[test]
    fn merges_config_proactive_voice_and_persona() {
        let root = temp_root("merge");
        let response = dispatch(
            &root,
            "POST",
            "config",
            "/api/pet/config",
            br#"{"model":"a.model3.json","clickThrough":true,"winW":420}"#,
        );
        assert_eq!(response.status, "200 OK");
        assert!(response.body.contains("a.model3.json"), "{}", response.body);

        dispatch(
            &root,
            "POST",
            "proactive",
            "/api/pet/proactive",
            br#"{"enabled":true,"intervalSec":60}"#,
        );
        dispatch(
            &root,
            "POST",
            "voice",
            "/api/pet/voice",
            br#"{"enabled":true,"voice":"zh-CN","asr":true}"#,
        );
        dispatch(
            &root,
            "POST",
            "persona",
            "/api/pet/persona",
            br#"{"activePetPersonaId":"pet-1"}"#,
        );

        let state = load_state(&root);
        assert_eq!(state["config"]["model"], "a.model3.json");
        assert_eq!(state["config"]["clickThrough"], true);
        assert_eq!(state["config"]["winW"], 420);
        assert_eq!(state["config"]["offsetX"], 0.0);
        assert_eq!(state["proactive"]["enabled"], true);
        assert_eq!(state["voice"]["asr"], true);
        assert_eq!(state["persona"]["activePetPersonaId"], "pet-1");
        let _ = std::fs::remove_dir_all(root);
    }

    /// Batch 21：`petThinkingEffort` 只接受 off / low / medium，默认 low；
    /// 非法值必须被收敛后再落盘（不能原样写进 `pet-state.json`）。
    #[test]
    fn pet_thinking_effort_is_normalized_and_defaults_to_low() {
        let root = temp_root("pet-effort");
        assert_eq!(default_state()["config"]["petThinkingEffort"], "low");

        for (input, want) in [
            ("off", "off"),
            ("low", "low"),
            ("medium", "medium"),
            ("high", "low"),
            ("", "low"),
        ] {
            let body = format!(r#"{{"petThinkingEffort":"{input}"}}"#);
            let response = dispatch(&root, "POST", "config", "/api/pet/config", body.as_bytes());
            assert_eq!(response.status, "200 OK");
            assert!(
                response.body.contains(&format!(r#""petThinkingEffort":"{want}""#)),
                "input={input} want={want} body={}",
                response.body
            );
            assert_eq!(load_state(&root)["config"]["petThinkingEffort"], want);
        }
        let _ = std::fs::remove_dir_all(root);
    }

    /// Batch 21：`proactive/test` 立刻产出一条事件（绕开冷却），`drain` 随后取走它，
    /// `events` 报 pending 与冷却剩余。
    #[test]
    fn proactive_test_event_is_drainable_and_reported() {
        let root = temp_root("proactive-events");
        let response = dispatch(
            &root,
            "POST",
            "proactive/test",
            "/api/pet/proactive/test",
            "{\"summary\":\"selftest\"}".as_bytes(),
        );
        assert_eq!(response.status, "200 OK");
        let created: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(created["ok"], true);
        assert_eq!(created["event"]["kind"], "test");
        assert!(
            created["event"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("selftest"),
            "{}",
            response.body
        );

        let events: Value =
            serde_json::from_str(&dispatch(&root, "GET", "proactive/events", "", b"").body).unwrap();
        assert_eq!(events["pending"], true);
        assert!(events["events"].as_array().map(|a| !a.is_empty()).unwrap_or(false));
        assert!(events["cooldownSecs"].as_u64().unwrap_or(0) >= 15);

        let drained: Value =
            serde_json::from_str(&dispatch(&root, "POST", "proactive/drain", "", b"{}").body)
                .unwrap();
        assert_eq!(drained["ok"], true);
        assert!(!drained["events"].as_array().unwrap().is_empty());

        let after: Value =
            serde_json::from_str(&dispatch(&root, "GET", "proactive/events", "", b"").body).unwrap();
        assert_eq!(after["pending"], false, "drain 之后不该再有未投递事件");
        let _ = std::fs::remove_dir_all(root);
    }

    /// Slice B1：`proactive/drain` 在原有字段之外带回 glance / typingActive / affect。
    #[test]
    fn proactive_drain_reports_glance_typing_and_affect() {
        let drained: Value =
            serde_json::from_str(&dispatch(Path::new("."), "POST", "proactive/drain", "", b"{}").body)
                .unwrap();
        assert_eq!(drained["ok"], true);
        assert!(drained["events"].is_array(), "原有 events 字段必须保留");
        assert!(
            drained["glance"].is_null() || drained["glance"].is_object(),
            "glance 只能是 null 或对象：{}",
            drained["glance"]
        );
        assert!(drained["typingActive"].is_boolean(), "typingActive 必须是布尔");
        for key in ["care", "curiosity", "dnd"] {
            let value = drained["affect"][key].as_f64().unwrap_or(f64::NAN);
            assert!(
                (0.0..=1.0).contains(&value),
                "affect.{key} 必须在 0..=1 之间，实际 {}",
                drained["affect"][key]
            );
        }
    }

    /// 切片 1：启动期回灌把盘上持久化的频次 / 开关 / 勿扰 / 场景同步进引擎，
    /// 且只做一次 —— 已初始化的引擎不许被盘上旧值再盖回去。
    #[test]
    fn hydrate_proactive_from_disk_restores_persisted_engine_flags() {
        let root = temp_root("proactive-hydrate");
        // 直接落盘 canonical 配置（`proactive_post` 走的就是这份）。
        let mut cfg = pet::load_config(&root);
        cfg.extra.insert(
            "proactive".to_string(),
            json!({
                "enabled": true,
                "cooldownSecs": 120,
                "dnd": false,
                "scenes": { "idleRemind": false, "downloadDone": true },
            }),
        );
        pet::save_config(&root, &cfg).unwrap();
        // 先摆成「daemon 刚起来」的默认态：关着 + 300s。
        lunac_core::pet_proactive::set_enabled(false);
        lunac_core::pet_proactive::set_cooldown_secs(300);

        apply_proactive_from_disk(&root);

        let status: Value =
            serde_json::from_str(&lunac_core::pet_proactive::status_json()).unwrap();
        assert_eq!(status["cooldownSecs"], 120, "频繁 (2分钟) 档位必须回灌进引擎");
        assert_eq!(status["enabled"], true, "开关状态必须回灌进引擎");
        assert_eq!(
            status["scenes"]["idleRemind"], false,
            "场景触发器必须回灌进引擎"
        );

        // 幂等：一旦初始化过（`proactive_post` / `POST config` 都会置位），回灌空操作。
        lunac_core::pet_proactive::set_cooldown_secs(300);
        mark_proactive_hydrated();
        hydrate_proactive_from_disk(&root);
        let status: Value =
            serde_json::from_str(&lunac_core::pet_proactive::status_json()).unwrap();
        assert_eq!(status["cooldownSecs"], 300, "已初始化的引擎不许被回灌覆盖");
        let _ = std::fs::remove_dir_all(root);
    }

    /// Slice B1：可见性路由来回透传 `visible`，隐藏后感知线程进入休眠。
    #[test]
    fn proactive_visibility_route_round_trips() {
        let shown = dispatch(
            Path::new("."),
            "POST",
            "proactive/visibility",
            "/api/pet/proactive/visibility",
            br#"{"visible":true}"#,
        );
        assert_eq!(shown.status, "200 OK");
        let body: Value = serde_json::from_str(&shown.body).unwrap();
        assert_eq!(body["ok"], true);
        assert_eq!(body["visible"], true);

        let hidden = dispatch(
            Path::new("."),
            "POST",
            "proactive/visibility",
            "/api/pet/proactive/visibility",
            br#"{"visible":false}"#,
        );
        let body: Value = serde_json::from_str(&hidden.body).unwrap();
        assert_eq!(body["visible"], false);
        lunac_core::pet_perception::set_pet_visible(false);
    }

    /// Batch B：`POST /api/pet/config` 携带 `proactiveCooldownSecs` / `proactiveEnabled`
    /// 或嵌套 `proactive.{cooldownSecs,enabled}` 时，必须立刻同步进进程内主动搭话引擎。
    #[test]
    fn config_route_syncs_proactive_frequency_into_the_engine() {
        let root = temp_root("proactive-config-sync");
        let response = dispatch(
            &root,
            "POST",
            "config",
            "/api/pet/config",
            br#"{"proactiveCooldownSecs":77,"proactiveEnabled":true}"#,
        );
        assert_eq!(response.status, "200 OK");
        let events: Value =
            serde_json::from_str(&dispatch(&root, "GET", "proactive/events", "", b"").body).unwrap();
        assert_eq!(events["cooldownSecs"], 77, "顶层数字字段要同步进引擎");
        assert_eq!(events["enabled"], true, "顶层布尔字段要同步进引擎");

        let nested = dispatch(
            &root,
            "POST",
            "config",
            "/api/pet/config",
            br#"{"proactive":{"cooldownSecs":42,"enabled":false}}"#,
        );
        assert_eq!(nested.status, "200 OK");
        let events: Value =
            serde_json::from_str(&dispatch(&root, "GET", "proactive/events", "", b"").body).unwrap();
        assert_eq!(events["cooldownSecs"], 42, "嵌套 proactive 也要同步进引擎");
        assert_eq!(events["enabled"], false);

        // 复位，避免进程级状态影响后续用例。
        let _ = dispatch(
            &root,
            "POST",
            "config",
            "/api/pet/config",
            br#"{"proactive":{"cooldownSecs":300,"enabled":true}}"#,
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn pet_state_writes_only_under_state_and_reads_legacy_read_only() {
        let root = temp_root("r2-state");
        let path = state_path(&root);
        assert!(
            path.ends_with(std::path::Path::new("state").join("pet").join("pet-state.json")),
            "{}",
            path.display()
        );

        // 旧 ModuleData 状态仍可读，但绝不能因此回写旧目录。
        let legacy = legacy_state_path(&root);
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, r#"{"voice":{"enabled":true}}"#).unwrap();
        let state = read_state(&root);
        assert_eq!(state["voice"]["enabled"], true);
        save_state(&root, &state).unwrap();
        assert!(path.is_file(), "新状态必须落到 state/pet/");
        assert_eq!(
            std::fs::read_to_string(&legacy).unwrap(),
            r#"{"voice":{"enabled":true}}"#,
            "旧文件是只读迁移来源，不得被改写"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_non_object_payloads() {
        let root = temp_root("invalid");
        let response = dispatch(&root, "POST", "config", "/api/pet/config", b"[1,2]");
        assert_eq!(response.status, "400 Bad Request");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn resolves_a_model_directory_to_the_first_model3_json() {
        let root = temp_root("folder");
        let model_dir = root.join("Live2dbase").join("fox");
        std::fs::create_dir_all(&model_dir).unwrap();
        let model_path = model_dir.join("fox.model3.json");
        std::fs::write(
            &model_path,
            r#"{"Version":3,"FileReferences":{"Moc":"fox.moc3","Textures":[],"Motions":{}}}"#,
        )
        .unwrap();
        let body = json!({ "model": model_dir.to_string_lossy() }).to_string();
        let response = dispatch(&root, "POST", "config", "/api/pet/config", body.as_bytes());
        assert_eq!(response.status, "200 OK");
        let value: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(value["resolvedModel"], model_path.to_string_lossy().as_ref());
        assert_eq!(
            pet::load_config(&root).model,
            model_path.to_string_lossy().as_ref()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// 实机根因回归：模型目录的 `lunac.pet.json` 有热键，旧侧车
    /// `lunac-live2d/lunac.hotkeys.json` 停在空的 `{"hotkeys":[]}` —— 三条路由都必须只认单文件。
    #[test]
    fn hotkeys_and_chains_routes_read_and_write_lunac_pet_json() {
        let root = temp_root("model-pet-routes");
        let dir = root.join("Live2dbase").join("fox");
        std::fs::create_dir_all(dir.join("lunac-live2d")).unwrap();
        let model_path = dir.join("fox.model3.json");
        std::fs::write(
            &model_path,
            r#"{"Version":3,"FileReferences":{"Moc":"fox.moc3","Textures":[],"Motions":{}}}"#,
        )
        .unwrap();
        let legacy = dir.join("lunac-live2d").join("lunac.hotkeys.json");
        std::fs::write(&legacy, r#"{"hotkeys":[]}"#).unwrap();
        std::fs::write(
            dir.join("lunac.pet.json"),
            json!({
                "schemaVersion": 1,
                "hotkeys": [
                    { "id": "hk-1", "keys": "Ctrl+Alt+1", "actionType": "motion", "name": "wave", "enabled": true },
                    { "id": "hk-2", "keys": "Ctrl+Alt+2", "actionType": "chat", "name": "", "enabled": false }
                ],
                "chains": [ { "name": "打招呼", "steps": [] } ],
                "motionChains": { "motions": { "wave": { "loop": true, "steps": [] } }, "updatedAt": 7 }
            })
            .to_string(),
        )
        .unwrap();
        let body = json!({ "model": dir.to_string_lossy() }).to_string();
        let response = dispatch(&root, "POST", "config", "/api/pet/config", body.as_bytes());
        assert_eq!(response.status, "200 OK", "{}", response.body);

        // GET /api/pet/hotkeys：旧侧车是空表，必须返回 lunac.pet.json 里那两条。
        let response = dispatch(&root, "GET", "hotkeys", "/api/pet/hotkeys", b"");
        let value: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(value["ok"], true, "{}", response.body);
        assert_eq!(
            value["hotkeys"].as_array().map(Vec::len),
            Some(2),
            "{}",
            response.body
        );
        assert_eq!(value["hotkeys"][0]["keys"], "Ctrl+Alt+1");

        // POST /api/pet/hotkeys：落盘 lunac.pet.json，旧侧车一个字节都不许动。
        let posted = dispatch(
            &root,
            "POST",
            "hotkeys",
            "/api/pet/hotkeys",
            br#"[{"keys":"Ctrl+Shift+K","actionType":"motion","name":"wave"}]"#,
        );
        assert_eq!(posted.status, "200 OK", "{}", posted.body);
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("lunac.pet.json")).unwrap())
                .unwrap();
        assert_eq!(saved["hotkeys"].as_array().map(Vec::len), Some(1), "{saved}");
        assert_eq!(saved["hotkeys"][0]["keys"], "Ctrl+Shift+K");
        assert_eq!(
            saved["chains"][0]["name"], "打招呼",
            "写热键不许把别的段冲掉：{saved}"
        );
        assert_eq!(
            std::fs::read_to_string(&legacy).unwrap(),
            r#"{"hotkeys":[]}"#,
            "旧侧车不得再被写"
        );

        // GET /api/pet/chains：`chains` 数组与 `motions` 对象都要有。
        let response = dispatch(&root, "GET", "chains", "/api/pet/chains", b"");
        let value: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(value["ok"], true, "{}", response.body);
        assert_eq!(value["chains"][0]["name"], "打招呼", "{}", response.body);
        assert_eq!(value["motions"]["wave"]["loop"], true, "{}", response.body);
        assert_eq!(value["updatedAt"], 7, "{}", response.body);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn host_html_rewrites_assets_and_injects_the_token_shim() {
        let html = build_host_html("abc123");
        assert!(html.contains("/api/pet/engine/live2d-engine.js?token=abc123"));
        assert!(html.contains("window.__lunacPetApplyConfig"));
        assert!(html.contains("window.chrome.webview"));
        assert!(html.contains("token=abc123"));
        assert!(!html.contains("https://lunac.pet/engine/"));
    }

    #[test]
    fn engine_assets_reject_traversal() {
        let root = temp_root("engine");
        let response = dispatch(
            &root,
            "GET",
            "engine/../secret.js",
            "/api/pet/engine/../secret.js",
            b"",
        );
        assert_eq!(response.status, "403 Forbidden");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn voice_service_route_answers_start_stop_and_status() {
        let root = temp_root("voice-service");
        // `status` never blocks and answers one stable shape.
        let status = dispatch(
            &root,
            "POST",
            "voice/service",
            "/api/pet/voice/service",
            br#"{"action":"status"}"#,
        );
        assert_eq!(status.status, "200 OK");
        let value: Value = serde_json::from_str(&status.body).unwrap();
        assert_eq!(value["ok"], true);
        assert!(value["running"].is_boolean());
        assert!(value["message"].is_string());

        let stopped = dispatch(
            &root,
            "POST",
            "voice/service",
            "/api/pet/voice/service",
            br#"{"action":"stop"}"#,
        );
        assert_eq!(stopped.status, "200 OK");
        let value: Value = serde_json::from_str(&stopped.body).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["running"], false);

        // An unknown action degrades to `status`, never a 404.
        let unknown = dispatch(
            &root,
            "POST",
            "voice/service",
            "/api/pet/voice/service",
            br#"{"action":"whatever"}"#,
        );
        assert_eq!(unknown.status, "200 OK");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn ocr_excerpt_cleans_dedupes_and_caps_chars() {
        let lines = vec![
            "   ".to_string(),
            "---".to_string(),
            "Hello   world".to_string(),
            "Hello world".to_string(),
            "第二行：内容".to_string(),
        ];
        assert_eq!(clean_ocr_excerpt(&lines), "Hello world\n第二行：内容");
        let capped = clean_ocr_excerpt(&["汉".repeat(400)]);
        assert_eq!(capped.chars().count(), CAPTURE_EXCERPT_MAX_CHARS);
    }

    #[test]
    fn persona_suggestions_flow_add_dedupe_adopt_and_delete() {
        let root = temp_root("persona-suggestions");
        // 准备一份 personas.json（含其他字段，采纳时只准动 prompt）。
        let personas_path = root.join("config").join("pet").join("personas.json");
        std::fs::create_dir_all(personas_path.parent().unwrap()).unwrap();
        std::fs::write(
            &personas_path,
            serde_json::to_string_pretty(&json!({
                "personas": [{
                    "id": "gentle",
                    "name": "温柔",
                    "prompt": "原有提示词",
                    "builtin": true,
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        let added = dispatch(
            &root,
            "POST",
            "persona/suggestions/add",
            "/api/pet/persona/suggestions/add",
            r#"{"personaId":"gentle","suggestion":"多说一句关心的话","reason":"用户偏好"}"#
                .as_bytes(),
        );
        let value: Value = serde_json::from_str(&added.body).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["duplicate"], false);
        let id = value["suggestions"][0]["id"].as_str().unwrap().to_string();

        // 同一条再加一次：去重，不新增条目。
        let again = dispatch(
            &root,
            "POST",
            "persona/suggestions/add",
            "/api/pet/persona/suggestions/add",
            r#"{"personaId":"gentle","suggestion":"多说一句关心的话"}"#.as_bytes(),
        );
        let value: Value = serde_json::from_str(&again.body).unwrap();
        assert_eq!(value["duplicate"], true);
        assert_eq!(value["suggestions"].as_array().unwrap().len(), 1);

        // 池文件无 BOM（首字节直接是 `{`）。
        let raw = std::fs::read(persona_suggestions_path(&root)).unwrap();
        assert_eq!(raw.first().copied(), Some(b'{'));

        let listed = dispatch(
            &root,
            "GET",
            "persona/suggestions",
            "/api/pet/persona/suggestions?personaId=gentle",
            b"",
        );
        let value: Value = serde_json::from_str(&listed.body).unwrap();
        assert_eq!(value["suggestions"].as_array().unwrap().len(), 1);

        // 采纳：只把编辑后的文本追加到 gentle 的 prompt 末尾，其他字段原样保留。
        let adopted = dispatch(
            &root,
            "POST",
            "persona/suggestions/adopt",
            "/api/pet/persona/suggestions/adopt",
            format!(r#"{{"id":"{id}","editedText":"被编辑后的建议"}}"#).as_bytes(),
        );
        let value: Value = serde_json::from_str(&adopted.body).unwrap();
        assert_eq!(value["ok"], true);
        let store: Value =
            serde_json::from_str(&std::fs::read_to_string(&personas_path).unwrap()).unwrap();
        assert_eq!(store["personas"][0]["prompt"], "原有提示词\n被编辑后的建议");
        assert_eq!(store["personas"][0]["name"], "温柔");
        assert_eq!(store["personas"][0]["builtin"], true);
        assert!(
            load_persona_suggestions(&root).is_empty(),
            "采纳后应从待审池删除"
        );

        // 再塞一条并物理删除。
        dispatch(
            &root,
            "POST",
            "persona/suggestions/add",
            "/api/pet/persona/suggestions/add",
            r#"{"personaId":"gentle","suggestion":"再加一句"}"#.as_bytes(),
        );
        let id = load_persona_suggestions(&root)[0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let deleted = dispatch(
            &root,
            "POST",
            "persona/suggestions/delete",
            "/api/pet/persona/suggestions/delete",
            format!(r#"{{"id":"{id}"}}"#).as_bytes(),
        );
        let value: Value = serde_json::from_str(&deleted.body).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["removed"], 1);
        assert!(load_persona_suggestions(&root).is_empty());
        let _ = std::fs::remove_dir_all(root);
    }
}
