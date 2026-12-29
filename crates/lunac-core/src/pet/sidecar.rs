use super::*;

// ══════════════════════════════════════════════════════════════════
//  桌宠旁挂文件 / 动作文件（v1 `commands.rs` 的对应物）
// ══════════════════════════════════════════════════════════════════
//
// 用户口径（2026-10-10）：**热键、表情、动作都跟模型文件夹走** —— 换模型 / 换机器
// 拷走整个文件夹就完整。布局与 v1 一致：
//   · `<模型目录>\lunac-live2d\lunac.hotkeys.json` / `lunac.chains.json`；
//   · lunac 新建的动作在 `<模型目录>\lunac-live2d\motions\`；
//   · 用户 / 作者自带的 `*.motion3.json` 原地不动（改名 / 删除按名先查新目录再查模型根）。
// 旧位置（模型目录根）由 `resolve_pet_side_file` 做一次性迁移（移动，失败则退回旧位置）。
//
// 口子收最小：side 文件只认固定文件名；动作文件只认**纯文件名 + `.motion3.json`**。

pub(crate) const PET_SIDE_DIR: &str = "lunac-live2d";
pub(crate) const PET_MOTIONS_SUBDIR: &str = "motions";

/// 模型文件（`*.model3.json`）所在目录。
pub(crate) fn pet_model_dir(model_path: &str) -> Result<std::path::PathBuf, String> {
    let path = std::path::Path::new(model_path);
    if !path.is_file() {
        return Err("模型文件不存在".to_string());
    }
    path.parent()
        .map(|dir| dir.to_path_buf())
        .ok_or_else(|| "模型路径没有父目录".to_string())
}

// ══════════════════════════════════════════════════════════════════
//  控制台的数据面：热键 / 动作链 / 人格 / 记忆（Item 6 / 7 / 12）
// ══════════════════════════════════════════════════════════════════

/// `pet_model_dir` 的公开包装（`lib.rs` 的 FFI 层要按模型路径拿目录）。
pub fn pet_model_dir_from_path(
    model_path: &str,
) -> Result<std::path::PathBuf, String> {
    pet_model_dir(model_path)
}

/// 热键表文件名（与 `pet_side_file_path` 的 `lunac-live2d/` 目录一起定位）。
pub const SIDECAR_HOTKEYS: &str = "lunac.hotkeys.json";
/// 动作链文件名。
pub const SIDECAR_CHAINS: &str = "lunac.chains.json";
/// 调试参数旁挂文件名（CMD-035：v1 `lunac.params.json`，逐字同名）。
pub const SIDECAR_PARAMS: &str = "lunac.params.json";
/// UI 侧旁挂文件名（`idleMotions` / 动作页的「循环常驻」等纯前端偏好）。
pub const SIDECAR_UI: &str = "lunac.ui.json";
/// 调试参数别名表（CMD-061 Item 3）：`{ ParamId: { alias, description } }`。
pub const SIDECAR_PARAM_ALIASES: &str = "lunac.param-aliases.json";
/// 每个动作自己的参数链（CMD-061 Item 4），keyed by 动作名。
pub const SIDECAR_MOTION_CHAINS: &str = "lunac.motion-chains.json";

/// 「恢复 lunac_*」要重建的默认动作集（名字 + 该动作驱动的参数）。
///
/// 名字带 `lunac_` 前缀是刻意的：`motions-reset` 只碰这批，作者自带的动作一个不动。
/// 参数用 Cubism 标准 id，任何模型都有（缺失的会被引擎忽略，不会报错）。
pub const DEFAULT_LUNAC_MOTIONS: [(&str, &[&str]); 3] = [
    (
        "lunac_idle.motion3.json",
        &["ParamAngleX", "ParamAngleY", "ParamAngleZ"],
    ),
    (
        "lunac_wave.motion3.json",
        &["ParamAngleZ", "ParamArmLA"],
    ),
    (
        "lunac_nod.motion3.json",
        &["ParamAngleY", "ParamEyeLOpen", "ParamEyeROpen"],
    ),
];
/// 人格文本上限（超了截断，页面同步显示这个数）。
pub const PERSONA_MAX_CHARS: usize = 8000;

/// 热键动作类型（v1 `pet-hotkeys.ts` 的 8 种，逐字同键）。
///
/// 页面按这张表画「动作类型」下拉；`HOTKEY_ACTIONS` 也是 `normalize_hotkeys` 的合法值域。
pub const HOTKEY_ACTIONS: [&str; 8] = [
    "motion", "expression", "param", "chain", "toggleThrough", "console", "chat", "quit",
];

/// 读旁挂文件里某个键的数组（缺文件 / 坏 JSON / 不是数组 ⇒ 空）。
///
/// `dir` 是**模型目录**，文件在 `lunac-live2d/<name>`（旧位置也认，见 `resolve_pet_side_file`）。
// Plan A·P2：`pet_model_file.rs` 的迁移逻辑要用到它，放宽到 `pub(crate)`（签名不变）。
pub(crate) fn read_side_array(dir: &std::path::Path, name: &str, key: &str) -> Vec<Value> {
    let new_path = dir.join(PET_SIDE_DIR).join(name);
    let old_path = dir.join(name);
    let path = if new_path.is_file() {
        new_path
    } else if old_path.is_file() {
        old_path
    } else {
        return Vec::new();
    };
    let Some(text) = crate::hot_config_cache::read_cached_string(&path) else {
        return Vec::new();
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(value) => value
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// `lunac.params.json` 里的参数置顶表（CMD-035 / v1 同文件同名）。
///
/// 结构：`{ "params": [{ "id": "...", "value": 0.0 }] }`。坏值逐条丢弃，
/// 缺文件 ⇒ 空（调试页的「置顶」列表与显示窗的 `pagePins` 共用这一份）。
pub fn read_params(dir: &std::path::Path) -> Vec<Value> {
    let pet = read_model_pet(dir);
    if let Some(items) = pet.get("pinnedParams").and_then(Value::as_array) {
        let mut out: Vec<Value> = Vec::new();
        for item in items {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let id = id.trim();
            if id.is_empty() {
                continue;
            }
            let value = item.get("value").and_then(Value::as_f64).unwrap_or(0.0);
            out.push(json!({ "id": id, "value": value }));
        }
        // 单文件里已经有 `pinnedParams` 这一键 ⇒ 它就是权威（哪怕被清成 `[]`，
        // 也不许回落旧 sidecar 把数据复活回来）。
        return out;
    }
    read_side_array(dir, SIDECAR_PARAMS, "params")
        .into_iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(Value::as_str)?.trim().to_string();
            if id.is_empty() {
                return None;
            }
            let value = item.get("value").and_then(Value::as_f64).unwrap_or(0.0);
            Some(json!({ "id": id, "value": value }))
        })
        .collect()
}

/// 从模型目录的 `*.cdi3.json` 读出**全量参数表**（递归最多 2 层，取首个命中）。
///
/// 输出形状：`[{ "id", "name", "value", "def" }]`；`value` 用 [`read_params`] 里已存的
/// 置顶值（没存过 ⇒ `0.0`）。`cdi3.json` 里没列出、但置顶表里有的参数追加在末尾，
/// 一个不丢。目录下没有 `cdi3.json`（或解析失败）⇒ 直接回落 [`read_params`]。
pub fn read_model_params(dir: &std::path::Path) -> Vec<Value> {
    let saved_list = read_params(dir);
    let mut saved: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
    for item in &saved_list {
        if let Some(id) = item.get("id").and_then(Value::as_str) {
            let value = item.get("value").and_then(Value::as_f64).unwrap_or(0.0);
            saved.insert(id.to_string(), value);
        }
    }
    let Some(path) = find_cdi3_file(dir, 2) else {
        return saved_list;
    };
    let Some(text) = crate::hot_config_cache::read_cached_string(&path) else {
        return saved_list;
    };
    let Ok(doc) = serde_json::from_str::<Value>(&text) else {
        return saved_list;
    };
    let Some(items) = doc.get("Parameters").and_then(Value::as_array) else {
        return saved_list;
    };
    let mut out: Vec<Value> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for item in items {
        let Some(id) = item.get("Id").and_then(Value::as_str) else {
            continue;
        };
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        if !seen.insert(id.to_string()) {
            continue;
        }
        let display = item
            .get("Name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(id);
        let value = saved.get(id).copied().unwrap_or(0.0);
        out.push(json!({
            "id": id,
            "name": display,
            "value": value,
            "def": 0.0,
        }));
    }
    for item in &saved_list {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !seen.insert(id.to_string()) {
            continue;
        }
        let value = item.get("value").and_then(Value::as_f64).unwrap_or(0.0);
        out.push(json!({
            "id": id,
            "name": id,
            "value": value,
            "def": 0.0,
        }));
    }
    out
}

/// 递归（最多 `depth` 层）找首个 `*.cdi3.json`；同层按文件名字典序，结果稳定。
pub(crate) fn find_cdi3_file(dir: &std::path::Path, depth: u8) -> Option<std::path::PathBuf> {
    if depth == 0 {
        return None;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            dirs.push(path);
        } else if path
            .file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase())
            .is_some_and(|name| name.ends_with(".cdi3.json"))
        {
            files.push(path);
        }
    }
    files.sort();
    if let Some(first) = files.into_iter().next() {
        return Some(first);
    }
    dirs.sort();
    for sub in dirs {
        if let Some(found) = find_cdi3_file(&sub, depth - 1) {
            return Some(found);
        }
    }
    None
}

/// 写 `lunac.params.json`（合并式：整表替换，页面传什么就存什么）。
pub fn write_params(dir: &std::path::Path, params: &[Value]) -> Result<(), String> {
    let clean: Vec<Value> = params
        .iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(Value::as_str)?.trim().to_string();
            if id.is_empty() {
                return None;
            }
            Some(json!({
                "id": id,
                "value": item.get("value").and_then(Value::as_f64).unwrap_or(0.0),
            }))
        })
        .collect();
    write_sidecar(
        dir,
        SIDECAR_PARAMS,
        &json!({ "params": clean, "updatedAt": now_millis() }).to_string(),
    )?;
    // 单文件 `lunac.pet.json` 同步 `pinnedParams`。
    write_model_pet(dir, &json!({ "pinnedParams": clean }))?;
    Ok(())
}

/// 读调试参数别名表（CMD-061 Item 3）。
///
/// 形状：`{ "aliases": { "<ParamId>": { "alias": "左眼睁开", "description": "…" } },
/// "updatedAt": <ms> }`。缺文件 / 坏 JSON / 形状不对 ⇒ 空对象（页面按「没有别名」渲染）。
///
/// 修复 4：统一读单文件 `lunac.pet.json` 的 `params` 段（`migrate_model_pet` 会把旧
/// `lunac-live2d/lunac.param-aliases.json` 并进来）；**这一键不存在**才回落旧 sidecar。
pub fn read_param_aliases(model_dir: &std::path::Path) -> Value {
    let pet = read_model_pet(model_dir);
    if let Some(entry) = pet.get("params").filter(|value| value.is_object()) {
        return json!({
            "aliases": entry
                .get("aliases")
                .filter(|value| value.is_object())
                .cloned()
                .unwrap_or_else(|| json!({})),
            "updatedAt": entry.get("updatedAt").and_then(Value::as_u64).unwrap_or(0),
        });
    }
    let path = model_dir.join(PET_SIDE_DIR).join(SIDECAR_PARAM_ALIASES);
    let Some(text) = crate::hot_config_cache::read_cached_string(&path) else {
        return json!({ "aliases": {}, "updatedAt": 0 });
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return json!({ "aliases": {}, "updatedAt": 0 });
    };
    let aliases = value
        .get("aliases")
        .filter(|entry| entry.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    json!({
        "aliases": aliases,
        "updatedAt": value.get("updatedAt").and_then(Value::as_u64).unwrap_or(0),
    })
}

/// 写别名表。空别名 + 空说明的条目直接丢掉（用户「清空」等于删除这一条）。
pub fn write_param_aliases(model_dir: &std::path::Path, aliases: &Value) -> Result<(), String> {
    let mut clean: Map<String, Value> = Map::new();
    if let Some(map) = aliases.get("aliases").and_then(Value::as_object).or_else(|| aliases.as_object()) {
        for (id, entry) in map {
            let id = id.trim();
            if id.is_empty() {
                continue;
            }
            let alias = entry
                .get("alias")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let description = entry
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if alias.is_empty() && description.is_empty() {
                continue;
            }
            clean.insert(
                id.to_string(),
                json!({ "alias": alias, "description": description }),
            );
        }
    }
    let payload = json!({ "aliases": clean, "updatedAt": now_millis() });
    write_sidecar(model_dir, SIDECAR_PARAM_ALIASES, &payload.to_string())?;
    // 单文件 `lunac.pet.json` 的 `params` 段同步（权威读源，见 `read_param_aliases`）。
    write_model_pet(model_dir, &json!({ "params": payload }))?;
    Ok(())
}

/// 旧版动作参数链旁挂文件（`lunac-live2d/lunac.motion-chains.json`）的原始读数。
///
/// **只给迁移用**（`migrate_model_pet`）：它不能反过来调 `read_motion_chains`，
/// 否则「读 ⇒ 迁移 ⇒ 读」无限递归。
// Plan A·P2：同上，跨模块调用故放宽到 `pub(crate)`（签名不变）。
pub(crate) fn legacy_sidecar_motion_chains(model_dir: &std::path::Path) -> Value {
    let path = model_dir.join(PET_SIDE_DIR).join(SIDECAR_MOTION_CHAINS);
    let Some(text) = crate::hot_config_cache::read_cached_string(&path) else {
        return json!({ "motions": {}, "updatedAt": 0 });
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return json!({ "motions": {}, "updatedAt": 0 });
    };
    let motions = value
        .get("motions")
        .filter(|entry| entry.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    json!({
        "motions": motions,
        "updatedAt": value.get("updatedAt").and_then(Value::as_u64).unwrap_or(0),
    })
}

/// 读每个动作的参数链（CMD-061 Item 4）。
///
/// 形状：`{ "motions": { "<动作名>": { "loop": bool, "steps": [ … ] } }, "updatedAt": ms }`。
/// 统一读单文件 `lunac.pet.json` 的 `motionChains` 段（先自动迁移）；缺键 / 坏 JSON ⇒ 空对象。
pub fn read_motion_chains(model_dir: &std::path::Path) -> Value {
    let pet = migrate_model_pet(model_dir);
    let Some(entry) = pet.get("motionChains").filter(|value| value.is_object()) else {
        return json!({ "motions": {}, "updatedAt": 0 });
    };
    json!({
        "motions": entry
            .get("motions")
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| json!({})),
        "updatedAt": entry.get("updatedAt").and_then(Value::as_u64).unwrap_or(0),
    })
}

/// 写每个动作的参数链（整表替换，页面 / AI 传什么就存什么）。
///
/// 同步落盘 **`lunac.pet.json` 的 `motionChains` 段**（权威读源）；旧 sidecar 留一份兼容。
pub fn write_motion_chains(model_dir: &std::path::Path, data: &Value) -> Result<(), String> {
    let motions = data
        .get("motions")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let payload = json!({ "motions": motions, "updatedAt": now_millis() });
    write_sidecar(model_dir, SIDECAR_MOTION_CHAINS, &payload.to_string())?;
    write_model_pet(model_dir, &json!({ "motionChains": payload }))
}

/// 写整张动作链表（AI / 桥的另一半；`read_chains` 是它的读侧）。
///
/// 同步落盘 **`lunac.pet.json` 的 `chains` 段**（权威读源）；旧 sidecar 留一份兼容。
pub fn write_chains(model_dir: &std::path::Path, chains: &[Value]) -> Result<(), String> {
    write_sidecar(
        model_dir,
        SIDECAR_CHAINS,
        &json!({ "chains": chains, "updatedAt": now_millis() }).to_string(),
    )?;
    write_model_pet(model_dir, &json!({ "chains": chains }))
}

/// 热键表落盘：**单文件 `lunac.pet.json` 的 `hotkeys` 段是权威读源**，旧
/// `lunac-live2d/lunac.hotkeys.json` 同步留一份（兼容老版本 / 外部工具）。
///
/// 所有写热键的入口都必须走这里 —— 以前只写 sidecar，`lunac.pet.json` 里那份
/// 永远停在迁移时的旧快照，重开模型就「热键全丢了」。
pub(crate) fn persist_hotkeys(dir: &std::path::Path, list: &[Value]) -> Result<(), String> {
    write_sidecar(
        dir,
        SIDECAR_HOTKEYS,
        &json!({ "hotkeys": list, "updatedAt": now_millis() }).to_string(),
    )?;
    write_model_pet(dir, &json!({ "hotkeys": list }))
}

/// 递归找 `*.vtube.json`（深度 ≤ 5、条目 ≤ 200），按路径排序。
///
/// CMD-060 Item 1：模型包里的 VTS 热键表经常埋在 `Export/` 这类子目录，
/// 只扫一层会「导入完 0 条热键」，用户以为功能坏了。
pub fn find_vtube_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    const MAX_DEPTH: usize = 5;
    const MAX_FILES: usize = 200;
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    let mut queue: std::collections::VecDeque<(std::path::PathBuf, usize)> =
        std::collections::VecDeque::new();
    queue.push_back((dir.to_path_buf(), 0));
    while let Some((current, depth)) = queue.pop_front() {
        if out.len() >= MAX_FILES {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < MAX_DEPTH {
                    queue.push_back((path, depth + 1));
                }
                continue;
            }
            let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            if name.to_ascii_lowercase().ends_with(".vtube.json") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// 找一份可用的 `.vtube.json`（模型目录 → `<exe 根>` → 用户主目录，均递归）。
pub(crate) fn find_vtube_file() -> Option<std::path::PathBuf> {
    let root = exe_root();
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(cfg) = pet_model_dir(&load_config(&root).model) {
        dirs.push(cfg);
    }
    dirs.push(root.clone());
    if let Ok(home) = std::env::var("USERPROFILE") {
        if !home.trim().is_empty() {
            dirs.push(std::path::PathBuf::from(home));
        }
    }
    for dir in dirs {
        if let Some(hit) = find_vtube_files(&dir).into_iter().next() {
            return Some(hit);
        }
    }
    None
}

/// VTS 的键名 → 本桌宠的规范主键名（`LeftControl`+`Key1` → `Ctrl`+`1`）。
///
/// VTS 导出的是 KeyboardEvent 的 `code` 名；这里只翻译顶层拿到的那几种写法，
/// 认不出来的原样交给 `canonical_main_key` 再试一次。
pub(crate) fn vts_key_part(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    let mapped = match lower.as_str() {
        "leftcontrol" | "rightcontrol" | "control" | "ctrl" => "Ctrl",
        "leftshift" | "rightshift" | "shift" => "Shift",
        "leftalt" | "rightalt" | "alt" => "Alt",
        "leftmeta" | "rightmeta" | "meta" | "win" | "os" => "Win",
        _ => return None,
    };
    Some(mapped)
}

/// 从 VTube Studio 的 `.vtube.json` 热键表导入（CMD-035 Item 3 / CMD-055 Item 4）。
///
/// VTS 导出的结构是 `{ "hotkeys": [{ "name": "...", "action": "...", "file": "...",
/// "hotkey": "leftcontrol+key1" }] }`；
/// 这里**保留全部能映射的动作类热键**，并且尽量保留它原来的键位组合：
///   · 动作（`TriggerAnimation` / `motion`）⇒ 动作类热键；
///   · 表情（`TriggerExpression` / `expression`）⇒ 表情类热键（VTS 的表情也要能用）；
///   · 其余类型（插件触发 / 开网页）⇒ 丢弃，本桌宠没有对应动作；
///   · 键位为空的热键也保留（`enabled: false`），用户在热键页自己录一个就行。
///
/// 返回 `(热键条目, 错误)`；文件读不到 / 坏 JSON 时条目为空、错误非空。
// Plan A·P2：同上，跨模块调用故放宽到 `pub(crate)`（签名不变）。
pub(crate) fn read_vtube_hotkeys(path: &str) -> (Vec<Value>, String) {
    let path = path.trim();
    // 页面没有文件选择器（控制台是纯页面），所以空路径 = **自动找**：模型目录、
    // `<exe 根>`、用户主目录下的 `*.vtube.json`（VTS 导出的默认落点就在这几处）。
    let resolved = if path.is_empty() {
        find_vtube_file()
    } else {
        Some(std::path::PathBuf::from(path))
    };
    let Some(resolved) = resolved else {
        return (
            Vec::new(),
            "没找到 .vtube.json：先用 VTube Studio 导出热键表，或把它放到模型目录".to_string(),
        );
    };
    let Some(text) = crate::hot_config_cache::read_cached_string(&resolved) else {
        return (Vec::new(), "读不到这个文件".to_string());
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return (Vec::new(), "不是合法 JSON".to_string());
    };
    let list = value
        .get("hotkeys")
        .or_else(|| value.get("Hotkeys"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if list.is_empty() {
        return (Vec::new(), "文件里没有热键条目".to_string());
    }
    let mut out: Vec<Value> = Vec::new();
    for item in list {
        // CMD-060 Item 1：VTS 自己的导出是 PascalCase（`Name` / `Action` / `File`），
        // 旧的 camelCase 导出也要继续认。
        let name = json_str_any(&item, &["name", "Name"]);
        if name.is_empty() {
            continue;
        }
        let action = json_str_any(&item, &["action", "Action"]);
        let action_lower = action.to_ascii_lowercase();
        let is_motion = action_lower.contains("triggeranimation")
            || action_lower.contains("motion");
        let is_expr = action_lower.contains("triggerexpression")
            || action_lower.contains("expression");
        if !is_motion && !is_expr {
            // 插件触发 / 开网页这类本桌宠没有对应动作，导入只会留一排点了没反应的条目。
            continue;
        }
        // 键位组合：VTS 存的是 `leftcontrol+key1` 这种 code 串，翻译成 `Ctrl+1`。
        let combo = read_vtube_combo(&item);
        if is_expr {
            let expr = json_str_any(&item, &["file", "File"]);
            let expr = if expr.is_empty() {
                name.clone()
            } else {
                expr.rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(&expr)
                    .trim_end_matches(".exp3.json")
                    .to_string()
            };
            out.push(json!({
                "id": format!("vtube-{}", out.len() + 1),
                "keys": combo,
                "actionType": "expression",
                "action": { "type": "expression", "name": expr },
                "name": expr,
                "enabled": vts_hotkey_active(&item),
                "label": name,
            }));
            continue;
        }
        // 动作名：优先 `file`（VTS 记的是模型里的相对路径），否则用热键名。
        let file = json_str_any(&item, &["file", "File"]);
        let motion = if file.is_empty() { name.clone() } else { file };
        let motion = motion
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&motion)
            .trim_end_matches(".motion3.json")
            .to_string();
        out.push(json!({
            "id": format!("vtube-{}", out.len() + 1),
            "keys": combo,
            "actionType": "motion",
            "action": { "type": "motion", "name": motion },
            "name": motion,
            "enabled": vts_hotkey_active(&item),
            "label": name,
        }));
    }
    if out.is_empty() {
        (out, "没有可映射的动作 / 表情类热键".to_string())
    } else {
        (out, String::new())
    }
}

/// VTS 条目在 VTS 里是不是站着的（`IsActive` / `isActive`）。
///
/// **导入一律关闭**（用户 2026-12-01）：导入是一次批量搬运，不是用户逐条授权 ——
/// 缺省 `true` 的老口径让 31 条热键一进来 24 条全亮着，用户还得一条条去关。
/// VTS 里显式写着 `IsActive: true` 的也不点亮：开关只由用户在热键页自己打开。
#[allow(dead_code)]
pub(crate) fn vts_hotkey_active(_item: &Value) -> bool {
    false
}

/// 依次取第一个存在的字符串字段（大小写两种写法都认）。
pub(crate) fn json_str_any(item: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| item.get(*key).and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_string()
}

/// VTS 键位条目的取值：`Triggers` 既可能是 `{Trigger1,Trigger2,Trigger3}`，
/// 也可能是 `[{Key, Value}, ...]` / `["LeftControl", ...]`（两种导出都在野外见过）。
pub(crate) fn vts_trigger_parts(item: &Value) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let Some(triggers) = item.get("Triggers").or_else(|| item.get("triggers")) else {
        return parts;
    };
    match triggers {
        Value::Object(map) => {
            for key in ["Trigger1", "Trigger2", "Trigger3", "trigger1", "trigger2", "trigger3"] {
                if let Some(text) = map.get(key).and_then(Value::as_str) {
                    let text = text.trim();
                    if !text.is_empty() {
                        parts.push(text.to_string());
                    }
                }
            }
        }
        Value::Array(list) => {
            for entry in list {
                let text = match entry {
                    Value::String(text) => text.trim().to_string(),
                    Value::Object(map) => json_str_any(
                        &Value::Object(map.clone()),
                        &["Key", "key", "Code", "code", "Value", "value"],
                    ),
                    _ => String::new(),
                };
                if !text.is_empty() {
                    parts.push(text);
                }
            }
        }
        _ => {}
    }
    parts
}

/// VTS 条目里的键位 → 规范化热键串（`leftcontrol+key1` → `Ctrl+1`）。
///
/// CMD-060 Item 1：除了 `hotkey` / `keys` / `key`（大小写两种写法），还认
/// `Triggers.{Trigger1,Trigger2,Trigger3}` —— VTS 自己的导出给的是后者。
///
/// 认不出 / 没绑定的条目返回空串：条目**留在列表里**（可编辑），只是不参与
/// `RegisterHotKey`。旧实现遇到这种条目整条删掉，于是「导入了 100% 却一条都不剩」。
pub(crate) fn read_vtube_combo(item: &Value) -> String {
    let mut raw = json_str_any(item, &["hotkey", "Hotkey", "keys", "Keys", "key", "Key"]);
    if raw.is_empty() {
        raw = vts_trigger_parts(item).join("+");
    }
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    let mut mods: Vec<&str> = Vec::new();
    let mut main = "";
    for part in raw.split('+') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match vts_key_part(part) {
            Some(known) => {
                if !mods.contains(&known) {
                    mods.push(known);
                }
            }
            None => main = part,
        }
    }
    if main.is_empty() {
        return String::new();
    }
    hotkey_normalize(&mods, main).unwrap_or_default()
}

/// 动作文件的 `Meta` 段（新建动作模板 / 动作页的信息展示用）。
///
/// 读不到 / 坏 JSON / 没有 `Meta` ⇒ 空对象（页面据此显示「没有元信息」）。
pub fn motion_meta_json(model_path: &str, name: &str) -> String {
    let found = match find_motion_file(model_path, name) {
        Ok(path) => path,
        Err(e) => return json!({ "ok": false, "error": e }).to_string(),
    };
    let Some(path) = found else {
        return json!({ "ok": false, "error": "动作文件不存在" }).to_string();
    };
    let meta = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.get("Meta").cloned())
        .unwrap_or_else(|| json!({}));
    json!({
        "ok": true,
        "path": path.to_string_lossy().to_string(),
        "meta": meta,
    })
    .to_string()
}

/// 写一个旁挂 JSON 文件（目录不存在就建）。`dir` 是**模型目录**。
pub fn write_sidecar(dir: &std::path::Path, name: &str, json: &str) -> Result<(), String> {
    let target = dir.join(PET_SIDE_DIR).join(name);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("建目录失败：{e}"))?;
    }
    crate::hot_config_cache::write_cached_string(&target, json)
        .map_err(|e| format!("写 {name} 失败：{e}"))
}

/// 旧版动作链旁挂文件（`lunac-live2d/lunac.chains.json`）的原始读数。**只给迁移用**。
// Plan A·P2：同上，跨模块调用故放宽到 `pub(crate)`（签名不变）。
pub(crate) fn legacy_sidecar_chains(dir: &std::path::Path) -> Vec<Value> {
    let path = dir.join(PET_SIDE_DIR).join(SIDECAR_CHAINS);
    let Some(text) = crate::hot_config_cache::read_cached_string(&path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    match value.get("chains").and_then(Value::as_array) {
        Some(items) => items.clone(),
        None => Vec::new(),
    }
}

/// 旧版热键旁挂文件（`lunac-live2d/lunac.hotkeys.json`）的原始读数。**只给迁移用**。
// Plan A·P2：同上，跨模块调用故放宽到 `pub(crate)`（签名不变）。
pub(crate) fn legacy_sidecar_hotkeys(dir: &std::path::Path) -> Vec<Value> {
    let path = dir.join(PET_SIDE_DIR).join(SIDECAR_HOTKEYS);
    let Some(text) = crate::hot_config_cache::read_cached_string(&path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    normalize_hotkeys(value.get("hotkeys"))
}

/// 读动作链表：统一从单文件 `lunac.pet.json` 的 `chains` 段取。
///
/// 先 [`migrate_model_pet`] —— 打开一个**已有**模型目录（没有重新走一遍导入流程）
/// 也会顺手把同目录 `*.vtube.json` 与旧 sidecar 合并进 `lunac.pet.json`。
/// 之后**只看 key 在不在**：用户把动作链清空成 `[]` 之后，旧文件里的数据绝不复活。
pub fn read_chains(dir: &std::path::Path) -> Vec<Value> {
    let pet = migrate_model_pet(dir);
    match pet.get("chains") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

/// 读热键表：统一从单文件 `lunac.pet.json` 的 `hotkeys` 段取（先自动迁移）。
///
/// 同样只看 key 在不在 —— 清空成 `[]` 就是「真的没有热键了」，不许把旧 sidecar 复活。
pub fn read_hotkeys(dir: &std::path::Path) -> Vec<Value> {
    let pet = migrate_model_pet(dir);
    match pet.get("hotkeys") {
        Some(items) if items.is_array() => normalize_hotkeys(Some(items)),
        _ => Vec::new(),
    }
}
