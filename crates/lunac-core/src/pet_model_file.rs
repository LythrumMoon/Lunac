//! `lunac.pet.json` 单文件配置的读写与迁移（原 `pet.rs` 内联实现）。
//!
//! Plan A·P2（2026-12-13）：**纯机械搬运**，零逻辑改动。公开符号由 `pet.rs` 里的
//! `pub use crate::pet_model_file::*;` 原样转发，调用方的 `lunac_core::pet::*` 路径不变。

use crate::pet::{
    find_vtube_files, legacy_sidecar_chains, legacy_sidecar_hotkeys, legacy_sidecar_motion_chains,
    normalize_hotkeys, read_param_aliases, read_params, read_side_array, read_vtube_hotkeys,
    SIDECAR_UI,
};
use serde_json::{json, Value};

/// 模型目录单文件配置：`<模型目录>/lunac.pet.json`（每个模型目录 1 个）。
///
/// 收口同一模型的热键、动作链、参数快照、参数置顶、别名、常驻动作、变换/窗口尺寸：
/// 换模型 = 拷走整个文件夹，重开桌宠 / 控制台 100% 复位回上次状态。
pub const MODEL_PET_FILE: &str = "lunac.pet.json";

/// 读 `<模型目录>/lunac.pet.json`（不存在 / 坏 JSON ⇒ 默认空壳 `schemaVersion: 1`）。
pub fn read_model_pet(model_dir: &std::path::Path) -> Value {
    let path = model_dir.join(MODEL_PET_FILE);
    crate::hot_config_cache::read_cached_string(&path)
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({ "schemaVersion": 1 }))
}

/// 合并式写 `<模型目录>/lunac.pet.json`：已有键保留，patch 覆盖顶层段。
///
/// 坏值一律以合法结构兜底：`schemaVersion` 恒为 `1`。
pub fn write_model_pet(model_dir: &std::path::Path, patch: &Value) -> Result<(), String> {
    let mut current = read_model_pet(model_dir);
    let map = current
        .as_object_mut()
        .ok_or_else(|| "lunac.pet.json 不是对象".to_string())?;
    if let Some(incoming) = patch.as_object() {
        for (key, value) in incoming {
            if value.is_null() {
                continue;
            }
            map.insert(key.clone(), value.clone());
        }
    }
    map.insert("schemaVersion".to_string(), json!(1));
    std::fs::create_dir_all(model_dir).map_err(|e| format!("创建模型目录失败：{e}"))?;
    let text = serde_json::to_string_pretty(&current).map_err(|e| format!("序列化失败：{e}"))?;
    crate::hot_config_cache::write_cached_string(&model_dir.join(MODEL_PET_FILE), &text)
        .map_err(|e| format!("写 lunac.pet.json 失败：{e}"))
}

/// 若 `lunac.pet.json` 缺某个段，自动合并同目录旧文件（`*.vtube.json` /
/// 旧版 `lunac-live2d/lunac.hotkeys.json` / `lunac.chains.json` / `lunac.params.json`）。
///
/// 返回迁移后的 JSON；已是完整单文件则原样返回（幂等，不重复覆盖用户的修改）。
pub fn migrate_model_pet(model_dir: &std::path::Path) -> Value {
    let path = model_dir.join(MODEL_PET_FILE);
    let existing = if path.is_file() {
        read_model_pet(model_dir)
    } else {
        json!({ "schemaVersion": 1 })
    };
    let mut merged = existing.clone();
    let Some(map) = merged.as_object_mut() else {
        return json!({ "schemaVersion": 1 });
    };
    // 每段的「有没有」一律用 `contains_key`：用户把某段清空成 `[]` / `{}` 也是
    // 「已经有这一键」，绝不能因为「空的」就把旧 sidecar 的数据复活回来。
    // 热键：先读旧版 `lunac-live2d/lunac.hotkeys.json`，没有再扫 `*.vtube.json`。
    if !map.contains_key("hotkeys") {
        let legacy_hotkeys = legacy_sidecar_hotkeys(model_dir);
        if !legacy_hotkeys.is_empty() {
            map.insert("hotkeys".to_string(), Value::Array(legacy_hotkeys));
        } else {
            let mut vtube_hotkeys: Vec<Value> = Vec::new();
            for vtube in find_vtube_files(model_dir) {
                let (items, _) = read_vtube_hotkeys(&vtube.to_string_lossy());
                for mut item in items {
                    if let Value::Object(entry) = &mut item {
                        entry.insert(
                            "id".to_string(),
                            json!(format!("vtube-{}", vtube_hotkeys.len() + 1)),
                        );
                    }
                    vtube_hotkeys.push(item);
                }
            }
            let normalized = normalize_hotkeys(Some(&Value::Array(vtube_hotkeys)));
            if !normalized.is_empty() {
                map.insert("hotkeys".to_string(), Value::Array(normalized));
            }
        }
    }
    if !map.contains_key("chains") {
        let chains = legacy_sidecar_chains(model_dir);
        if !chains.is_empty() {
            map.insert("chains".to_string(), Value::Array(chains));
        }
    }
    if !map.contains_key("motionChains") {
        let motion_chains = legacy_sidecar_motion_chains(model_dir);
        if motion_chains
            .get("motions")
            .and_then(Value::as_object)
            .is_some_and(|motions| !motions.is_empty())
        {
            map.insert("motionChains".to_string(), motion_chains);
        }
    }
    if !map.contains_key("idleMotions") {
        // 「循环常驻」清单（旧 `lunac-live2d/lunac.ui.json` 的 `idleMotions`）也并进单文件：
        // 用户口径是「换模型 = 拷走整个文件夹」，那份旧 sidecar 不该再是热键之外的漏网之鱼。
        let idle = read_side_array(model_dir, SIDECAR_UI, "idleMotions");
        if !idle.is_empty() {
            map.insert("idleMotions".to_string(), Value::Array(idle));
        }
    }
    if !map.contains_key("pinnedParams") {
        let pins = read_params(model_dir);
        if !pins.is_empty() {
            map.insert("pinnedParams".to_string(), Value::Array(pins));
        }
    }
    if !map.contains_key("params") {
        let aliases = read_param_aliases(model_dir);
        if aliases.as_object().is_some_and(|obj| !obj.is_empty()) {
            map.insert("params".to_string(), aliases);
        }
    }
    map.insert("schemaVersion".to_string(), json!(1));
    let _ = write_model_pet(model_dir, &merged);
    merged
}
