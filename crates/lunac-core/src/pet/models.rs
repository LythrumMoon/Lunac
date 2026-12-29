use super::*;

pub(crate) fn pet_side_file_path(model_path: &str, name: &str) -> Result<std::path::PathBuf, String> {
    Ok(pet_model_dir(model_path)?.join(PET_SIDE_DIR).join(name))
}

pub(crate) fn pet_side_legacy_path(model_path: &str, name: &str) -> Result<std::path::PathBuf, String> {
    Ok(pet_model_dir(model_path)?.join(name))
}

/// 读路径：新位置优先；只有旧位置有 ⇒ 顺手搬过去（搬不动就退回旧位置）。
pub(crate) fn resolve_pet_side_file(model_path: &str, name: &str) -> Result<std::path::PathBuf, String> {
    let new_path = pet_side_file_path(model_path, name)?;
    if new_path.is_file() {
        return Ok(new_path);
    }
    let old_path = pet_side_legacy_path(model_path, name)?;
    if old_path.is_file() {
        if let Some(parent) = new_path.parent() {
            if std::fs::create_dir_all(parent).is_ok() && std::fs::rename(&old_path, &new_path).is_ok()
            {
                return Ok(new_path);
            }
        }
        return Ok(old_path);
    }
    Ok(new_path)
}

/// 写路径：恒为新位置，并保证父目录存在（旧位置若还留着同一份，尽力先搬过去）。
pub(crate) fn prepare_pet_side_write(model_path: &str, name: &str) -> Result<std::path::PathBuf, String> {
    let new_path = pet_side_file_path(model_path, name)?;
    if let Some(parent) = new_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建 lunac-live2d 目录失败：{e}"))?;
    }
    if !new_path.is_file() {
        if let Ok(old_path) = pet_side_legacy_path(model_path, name) {
            if old_path.is_file() {
                let _ = std::fs::rename(&old_path, &new_path);
            }
        }
    }
    Ok(new_path)
}

pub(crate) fn read_side_file(model_path: &str, name: &str, what: &str) -> Result<Option<String>, String> {
    let path = resolve_pet_side_file(model_path, name)?;
    if !path.is_file() {
        return Ok(None);
    }
    crate::hot_config_cache::read_cached_string(&path)
        .map(Some)
        .ok_or_else(|| format!("读{what}失败"))
}

pub(crate) fn write_side_file(
    model_path: &str,
    name: &str,
    json: &str,
    what: &str,
) -> Result<String, String> {
    let path = prepare_pet_side_write(model_path, name)?;
    crate::hot_config_cache::write_cached_string(&path, json)
        .map_err(|e| format!("写{what}失败：{e}"))?;
    Ok(path.to_string_lossy().to_string())
}

/// 动作文件目录：`<模型目录>/lunac-live2d/motions`。
pub(crate) fn motion_file_dir(model_path: &str) -> Result<std::path::PathBuf, String> {
    Ok(pet_model_dir(model_path)?
        .join(PET_SIDE_DIR)
        .join(PET_MOTIONS_SUBDIR))
}

/// 校验动作文件名：只允许纯文件名 + `.motion3.json` 后缀。
pub(crate) fn motion_file_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("文件名不能为空".to_string());
    }
    if trimmed.contains('\\') || trimmed.contains('/') || trimmed.contains("..") {
        return Err("文件名只能是不带路径的名字".to_string());
    }
    if !trimmed.to_ascii_lowercase().ends_with(".motion3.json") {
        return Err("文件必须叫 *.motion3.json".to_string());
    }
    Ok(trimmed.to_string())
}

/// 「新建动作」没给参数时的回落 id 清单（CMD-055 Item 4）。
///
/// 优先用显示窗缓存的模型元数据里的参数 id（挑角度 / 身体这类看得见动静的），
/// 元数据还没到就退到三个 Cubism 标准参数名 —— **绝不能返回空表**，空表会生成
/// 一个 0 条曲线的动作文件，挂上去等于什么都没发生。
pub(crate) fn fallback_motion_ids(model_path: &str) -> Vec<String> {
    const PREFERRED: [&str; 3] = ["ParamAngleX", "ParamAngleZ", "ParamBodyAngleX"];
    let mut out: Vec<String> = Vec::new();
    let meta = MODEL_META
        .lock()
        .ok()
        .and_then(|slot| slot.clone());
    if let Some(meta) = meta {
        if let Some(list) = meta.get("parameters").and_then(Value::as_array) {
            for item in list {
                let Some(id) = item.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let id = id.trim();
                // 物理输出 / 明显是内部量的参数铺曲线没意义，跳过。
                if id.is_empty() || id.starts_with("ParamPhysics") {
                    continue;
                }
                if !out.iter().any(|existing| existing == id) {
                    out.push(id.to_string());
                }
            }
        }
    }
    if out.is_empty() {
        let physics = physics_output_ids(model_path);
        for id in PREFERRED {
            if !physics.iter().any(|item| item == id) {
                out.push(id.to_string());
            }
        }
    }
    out
}

/// 按名查现有动作文件：先新目录，再模型根（用户 / 作者自带）。
pub(crate) fn find_motion_file(model_path: &str, name: &str) -> Result<Option<std::path::PathBuf>, String> {
    let pure = motion_file_name(name)?;
    let dir = pet_model_dir(model_path)?;
    let new_path = dir.join(PET_SIDE_DIR).join(PET_MOTIONS_SUBDIR).join(&pure);
    if new_path.is_file() {
        return Ok(Some(new_path));
    }
    let old_path = dir.join(&pure);
    if old_path.is_file() {
        return Ok(Some(old_path));
    }
    Ok(None)
}

/// 一个动作文件（`{ 路径, 展示名 }`，与 v1 `MotionFile` 同形）。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MotionFileRef {
    pub path: String,
    pub name: String,
}

/// **递归**列出模型目录下所有 `*.motion3.json`（深度 ≤ 5、条目 ≤ 3000），按路径排序。
/// 顺序 = 注入引擎的组内序号（前端编号必须与它一致）。
pub fn list_motion_files(dir: &str) -> Result<Vec<MotionFileRef>, String> {
    const MAX_DEPTH: usize = 5;
    const MAX_FILES: usize = 3000;
    let root = std::path::PathBuf::from(dir);
    if !root.is_dir() {
        return Err("不是一个文件夹".to_string());
    }
    let mut out: Vec<MotionFileRef> = Vec::new();
    let mut queue: std::collections::VecDeque<(std::path::PathBuf, usize)> =
        std::collections::VecDeque::new();
    queue.push_back((root, 0));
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
            if !name.to_ascii_lowercase().ends_with(".motion3.json") {
                continue;
            }
            out.push(MotionFileRef {
                path: path.to_string_lossy().to_string(),
                name: name.trim_end_matches(".motion3.json").to_string(),
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// 递归列出 `*.exp3.json`（热键「重新导入」的回落数据源；展示名优先取 `Name`）。
pub fn list_exp3_files(dir: &str) -> Result<Vec<MotionFileRef>, String> {
    const MAX_DEPTH: usize = 5;
    const MAX_FILES: usize = 3000;
    let root = std::path::PathBuf::from(dir);
    if !root.is_dir() {
        return Err("不是一个文件夹".to_string());
    }
    let mut out: Vec<MotionFileRef> = Vec::new();
    let mut queue: std::collections::VecDeque<(std::path::PathBuf, usize)> =
        std::collections::VecDeque::new();
    queue.push_back((root, 0));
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
            let Some(file_name) = path.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            if !file_name.to_ascii_lowercase().ends_with(".exp3.json") {
                continue;
            }
            let display = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .and_then(|value| {
                    value
                        .get("Name")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| file_name.trim_end_matches(".exp3.json").to_string());
            out.push(MotionFileRef {
                path: path.to_string_lossy().to_string(),
                name: display,
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// 扫描一个模型文件夹（**递归**，深度 ≤ 5）：
/// `model3` / `vtube` / `motion3` / `exp3` / `cdi3` 五类绝对路径。
///
/// CMD-060 Item 1：只扫一层时，把模型包放在 `模型名/` 子目录里的作者资源
/// （`motions/`、`expressions/`、`Export/`）全部看不见 —— 导入完「热键 0 条、动作 0 个」。
pub fn scan_model_folder(dir: &str) -> Result<Value, String> {
    const MAX_DEPTH: usize = 5;
    let root = std::path::PathBuf::from(dir);
    if !root.is_dir() {
        return Err("不是一个文件夹".to_string());
    }
    let mut model3: Vec<String> = Vec::new();
    let mut vtube: Vec<String> = Vec::new();
    let mut motion3: Vec<String> = Vec::new();
    let mut exp3: Vec<String> = Vec::new();
    let mut cdi3: Vec<String> = Vec::new();
    let mut queue: std::collections::VecDeque<(std::path::PathBuf, usize)> =
        std::collections::VecDeque::new();
    queue.push_back((root, 0));
    while let Some((current, depth)) = queue.pop_front() {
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
            let Some(name) = path
                .file_name()
                .and_then(|value| value.to_str())
                .map(str::to_ascii_lowercase)
            else {
                continue;
            };
            let text = path.to_string_lossy().to_string();
            if name.ends_with(".model3.json") {
                model3.push(text);
            } else if name.ends_with(".vtube.json") {
                vtube.push(text);
            } else if name.ends_with(".motion3.json") {
                motion3.push(text);
            } else if name.ends_with(".exp3.json") {
                exp3.push(text);
            } else if name.ends_with(".cdi3.json") {
                cdi3.push(text);
            }
        }
    }
    model3.sort();
    vtube.sort();
    motion3.sort();
    exp3.sort();
    cdi3.sort();
    Ok(json!({
        "model3": model3,
        "vtube": vtube,
        "motion3": motion3,
        "exp3": exp3,
        "cdi3": cdi3,
    }))
}

// ── JSON 口子（给 FFI 用：失败也是一段 JSON，不让 Dart 侧抛异常）──────────

pub(crate) fn ok_error<T: Serialize>(result: Result<T, String>, key: &str) -> String {
    match result {
        Ok(value) => json!({ "ok": true, key: value }).to_string(),
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

/// side 文件白名单：`hotkeys` / `chains`（面板只允许这两个名字）。
pub(crate) fn side_name(kind: &str) -> Option<&'static str> {
    match kind {
        "hotkeys" => Some("lunac.hotkeys.json"),
        "chains" => Some("lunac.chains.json"),
        _ => None,
    }
}

// Plan A·P2（2026-12-13）：`lunac.pet.json` 单文件的读写 / 迁移搬到同级 `pet_model_file.rs`
// （纯机械搬运，零逻辑改动）。这里原样转发，`lunac_core::pet::*` 的路径与签名 100% 不变。
pub use crate::pet_model_file::*;

/// 由模型文件路径拿目录并读取单文件配置（不存在时自动迁移）。
pub fn model_pet_for_path(model_path: &str) -> Value {
    let Ok(dir) = pet_model_dir(model_path) else {
        return json!({ "schemaVersion": 1 });
    };
    migrate_model_pet(&dir)
}

pub fn read_side_json(model_path: &str, kind: &str) -> String {
    let Some(name) = side_name(kind) else {
        return json!({ "ok": false, "error": "未知的旁挂文件类型" }).to_string();
    };
    // 单文件 `lunac.pet.json` 已经是热键表 / 动作链的**权威读源**：旧侧车
    // `lunac-live2d/lunac.hotkeys.json` 可能停在迁移时的空表 `{"hotkeys":[]}`，
    // 直读它 = 控制台热键整表丢失（实机 31 条就是这么丢的）。任何调用方都得走这里。
    if let Ok(dir) = pet_model_dir(model_path) {
        let value = match kind {
            "hotkeys" => json!({ "hotkeys": read_hotkeys(&dir) }),
            _ => json!({ "chains": read_chains(&dir) }),
        };
        return json!({ "ok": true, "text": value.to_string() }).to_string();
    }
    match read_side_file(model_path, name, "旁挂文件") {
        Ok(text) => json!({ "ok": true, "text": text }).to_string(),
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

pub fn write_side_json(model_path: &str, kind: &str, json_text: &str) -> String {
    let Some(name) = side_name(kind) else {
        return json!({ "ok": false, "error": "未知的旁挂文件类型" }).to_string();
    };
    // 用户 2026-12-01：热键表的 `enabled` 只有 [`set_hotkey_enabled`] 一个写入者。
    // 面板（Dart）是整表回写的，拿着旧快照写盘就会把别条刚打开的开关抹掉 ——
    // 所以这里写盘前先按盘上那条归一化一遍，新条目一律按「关」落盘。
    let payload = if kind == "hotkeys" {
        hotkey_payload_for_write(model_path, json_text)
    } else {
        json_text.to_string()
    };
    let result = write_side_file(model_path, name, &payload, "旁挂文件");
    if result.is_ok() {
        // 单文件 `lunac.pet.json` 同步：重开桌宠 / 控制台只读这一份。
        if let Ok(dir) = pet_model_dir(model_path) {
            let key = if kind == "hotkeys" { "hotkeys" } else { "chains" };
            let value: Value = serde_json::from_str(&payload)
                .ok()
                .and_then(|v: Value| v.get(key).cloned())
                .unwrap_or(Value::Null);
            if !value.is_null() {
                let mut patch = Map::new();
                patch.insert(key.to_string(), value);
                let _ = write_model_pet(&dir, &Value::Object(patch));
            }
        }
    }
    if kind == "hotkeys" && result.is_ok() {
        // 面板（Dart）改完热键表也要重注册：`RegisterHotKey` 绑在显示窗线程的消息队列上，
        // 只能在那个线程里注册 —— 这里只投消息。
        notify_window(WM_PET_RELOAD_HOTKEYS, 0);
    }
    ok_error(result, "path")
}

pub fn motion_files_json(model_path: &str) -> String {
    match pet_model_dir(model_path) {
        Ok(dir) => ok_error(list_motion_files(&dir.to_string_lossy()), "files"),
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

pub fn motion_write_json(model_path: &str, name: &str, contents: &str) -> String {
    let result = (|| -> Result<String, String> {
        let pure = motion_file_name(name)?;
        let dir = motion_file_dir(model_path)?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建动作目录失败：{e}"))?;
        let path = dir.join(&pure);
        if path.exists() {
            return Err(format!("{pure} 已存在"));
        }
        std::fs::write(&path, contents).map_err(|e| format!("写动作文件失败：{e}"))?;
        Ok(path.to_string_lossy().to_string())
    })();
    ok_error(result, "path")
}

/// 「新建动作」：按模板生成一个 `*.motion3.json`（CMD-035）。
///
/// 模板口径（v1「新建动作」同义）：`Meta.Duration` 取 `duration` 秒，每个参数铺一条
/// 两点的线性曲线（`0` 秒 → `value`，末尾 → `value`）。`include_physics=false` 时
/// **排除物理输出参数**（它们每帧被物理写值，铺曲线无效），条目数为 0 也照样能存。
///
/// 已存在同名文件 ⇒ 拒绝（不覆盖用户的动作）。
pub fn motion_create_json(
    model_path: &str,
    name: &str,
    ids: &[String],
    duration: f64,
    value: f64,
    include_physics: bool,
) -> String {
    let result = (|| -> Result<String, String> {
        let pure = motion_file_name(name)?;
        let dir = motion_file_dir(model_path)?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建动作目录失败：{e}"))?;
        let path = dir.join(&pure);
        if path.exists() {
            return Err(format!("{pure} 已存在"));
        }
        let duration = if duration.is_finite() && duration > 0.0 {
            duration.min(600.0)
        } else {
            2.0
        };
        let value = if value.is_finite() { value } else { 0.0 };
        let physics = physics_output_ids(model_path);
        // CMD-055 Item 4：`ids` 为空时不能生成「0 条曲线」的空动作（引擎挂上去等于
        // 什么都不动）。回落到模型元数据里的参数（优先角度类），再不行用三个固定 id。
        let ids: Vec<String> = if ids.iter().any(|id| !id.trim().is_empty()) {
            ids.iter().map(|id| id.to_string()).collect()
        } else {
            fallback_motion_ids(model_path)
        };
        let mut curves: Map<String, Value> = Map::new();
        let mut skipped = 0usize;
        for id in &ids {
            let id = id.trim();
            if id.is_empty() {
                continue;
            }
            if !include_physics && physics.iter().any(|item| item == id) {
                skipped += 1;
                continue;
            }
            curves.insert(
                id.to_string(),
                json!({
                    "Target": "Parameter",
                    "Id": id,
                    // Cubism 3/4 线性段：`[段类型, 起点值, 起点时间, 终点时间, 终点值]`，
                    // 段类型 `0.0` = Linear（`1.0` 是 Bezier，要 5 个控制点，写错整条曲线
                    // 被引擎丢弃 —— 动作「播了但模型不动」）。
                    "Segments": [0.0, value, 0.0, duration, value],
                }),
            );
        }
        let template = json!({
            "Version": 3,
            "Meta": {
                "Duration": duration,
                "Fps": 30.0,
                "Loop": false,
                "AreBeziersRestricted": true,
                "CurveCount": curves.len(),
                "TotalSegmentCount": curves.len() * 2,
                "TotalPointCount": curves.len() * 2,
                "UserDataCount": 0,
                "TotalUserDataSize": 0,
            },
            "Curves": Value::Array(curves.into_iter().map(|(_, v)| v).collect()),
        });
        std::fs::write(&path, template.to_string()).map_err(|e| format!("写动作文件失败：{e}"))?;
        Ok(json!({
            "path": path.to_string_lossy().to_string(),
            "curves": json!(ids.len().saturating_sub(skipped)),
            "skipped": skipped,
        })
        .to_string())
    })();
    result
        .map(|extra| {
            // `ok_error` 只认字符串，这里手工拼：多带曲线条数给页面显示。
            let parsed: Value = serde_json::from_str(&extra).unwrap_or_else(|_| json!({}));
            json!({
                "ok": true,
                "path": parsed.get("path").cloned().unwrap_or(Value::Null),
                "curves": parsed.get("curves").cloned().unwrap_or(json!(0)),
                "skipped": parsed.get("skipped").cloned().unwrap_or(json!(0)),
            })
            .to_string()
        })
        .unwrap_or_else(|e| json!({ "ok": false, "error": e }).to_string())
}

pub fn motion_delete_json(model_path: &str, name: &str) -> String {
    let result = (|| -> Result<(), String> {
        let path = find_motion_file(model_path, name)?.ok_or_else(|| "文件不存在".to_string())?;
        std::fs::remove_file(&path).map_err(|e| format!("删除动作文件失败：{e}"))
    })();
    ok_error(result, "deleted")
}

pub fn motion_rename_json(model_path: &str, from: &str, to: &str) -> String {
    let result = (|| -> Result<String, String> {
        let source = find_motion_file(model_path, from)?.ok_or_else(|| "原文件不存在".to_string())?;
        let pure = motion_file_name(to)?;
        let target = source
            .parent()
            .ok_or_else(|| "原文件没有父目录".to_string())?
            .join(&pure);
        if target.exists() {
            return Err(format!("{pure} 已存在"));
        }
        std::fs::rename(&source, &target).map_err(|e| format!("重命名动作文件失败：{e}"))?;
        Ok(target.to_string_lossy().to_string())
    })();
    ok_error(result, "path")
}

pub fn exp3_files_json(model_path: &str) -> String {
    match pet_model_dir(model_path) {
        Ok(dir) => ok_error(list_exp3_files(&dir.to_string_lossy()), "files"),
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

pub fn scan_folder_json(model_path: &str) -> String {
    let result = pet_model_dir(model_path)
        .and_then(|dir| scan_model_folder(&dir.to_string_lossy()));
    ok_error(result, "scan")
}

/// 形象偏移的落盘口径：有限值取整（像素），非法值归零。
///
/// 页面 Alt+拖动算出来的是浮点；直接存 12.000000001 会让配置文件看着像坏了。
pub(crate) fn round_offset(value: f64) -> f64 {
    if value.is_finite() {
        value.round()
    } else {
        0.0
    }
}

/// 给配置 JSON 附加 `extraMotions`（模型目录里的动作清单；模型为空 ⇒ 空数组）。
///
/// 这不是配置字段（不会落盘）：只是「每次套用配置时按当前模型目录重扫一遍」，
/// 让桌宠窗的引擎把 `*.motion3.json` 注入 `Lunac` 合成组，序号与「预设动作」页一致。
///
/// **字段名必须是 `file`**：`live2d-engine.js` 的注入处是
/// `(t.extraMotions ?? []).filter(m => m && m.file)`，缺 `file` 的条目会被整条丢掉
/// （`Lunac` 组就是空的）。`file` 给**绝对路径**，引擎自己过 `convertFileSrc`
/// （我们的实现是 `/fs/<hex>`），所以这里不能再预先编码成 URL。
pub fn config_with_extra_motions(cfg: &PetConfig) -> Value {
    let mut value = serde_json::to_value(cfg).unwrap_or(Value::Null);
    let extras = if cfg.model.trim().is_empty() {
        json!([])
    } else {
        match pet_model_dir(&cfg.model) {
            Ok(dir) => match list_motion_files(&dir.to_string_lossy()) {
                Ok(files) => Value::Array(
                    files
                        .iter()
                        .map(|file| {
                            json!({
                                // 引擎读的字段（唯一被 filter 的那个）。
                                "file": file.path,
                                // 控制台 / 页面展示用的别名，保持向后兼容。
                                "path": file.path,
                                "name": file.name,
                            })
                        })
                        .collect(),
                ),
                Err(_) => json!([]),
            },
            Err(_) => json!([]),
        }
    };
    if let Value::Object(map) = &mut value {
        map.insert("extraMotions".to_string(), extras.clone());
        // CMD-060 Item 1：模型目录里**独立**的 `*.exp3.json` 也要被发现。
        // `model3.json` 的 `FileReferences.Expressions` 只列作者登记过的表情；
        // 用户自己（或别处）丢进表情目录的文件原本在控制台里根本看不到。
        // 字段名 `extraExpressions`，结构同 `extraMotions`（`file` 是绝对路径）。
        let extra_exprs = if cfg.model.trim().is_empty() {
            json!([])
        } else {
            match pet_model_dir(&cfg.model) {
                Ok(dir) => match list_exp3_files(&dir.to_string_lossy()) {
                    Ok(files) => Value::Array(
                        files
                            .iter()
                            .map(|file| {
                                json!({
                                    "file": file.path,
                                    "path": file.path,
                                    "name": file.name,
                                })
                            })
                            .collect(),
                    ),
                    Err(_) => json!([]),
                },
                Err(_) => json!([]),
            }
        };
        map.insert("extraExpressions".to_string(), extra_exprs);
        // 「调试」页的实时参数滑条要按物理输出过滤（这些参数每帧被物理写值，
        // 滑条拖了也看不见效果）。页面不该再自己去读 physics3.json。
        map.insert(
            "physicsOutputs".to_string(),
            json!(physics_output_ids(&cfg.model)),
        );
        // 参数置顶表（`lunac.params.json`）：页面开局就套一遍，不用等用户点「置顶」。
        // CMD-055 Item 4：**不能塞进 `"params"`** —— `params` 是配置里的参数字典
        // （map），这里塞一个数组进去会把整张表覆盖成数组，页面读 `c.params` 时
        // 类型对不上、模型参数直接失效。用独立字段 `pinnedParams` 承载。
        let params = match pet_model_dir(&cfg.model) {
            Ok(dir) => Value::Array(read_params(&dir)),
            Err(_) => json!([]),
        };
        map.insert("pinnedParams".to_string(), params);
        // 每个动作的「循环常驻」开关。CMD-062 Item 3：发**完整文件路径**
        // （`{"file": path}`），否则引擎的 `idxOfMotionFile` 查不到、返回 -1，
        // 整条清单被丢掉（勾了「循环」什么都没发生）。
        map.insert(
            "idleMotions".to_string(),
            json!(idle_motion_files(&cfg.model)),
        );
        // CMD-061：显示窗也要能播「动作 / 动作链」，而它只吃这份 `apply.config`
        // （`console-state` 只发给控制台）。这几份数据本来就随配置一起读，塞在同一个
        // 包里最省一次往返 —— 缺了它们，控制台点播放时显示窗找不到对应的动作 / 链。
        map.insert("motionList".to_string(), extras);
        let (chains, motion_chains, param_aliases) = match pet_model_dir(&cfg.model) {
            Ok(dir) => (
                json!(read_chains(&dir)),
                read_motion_chains(&dir),
                read_param_aliases(&dir),
            ),
            Err(_) => (
                json!([]),
                json!({ "motions": {}, "updatedAt": 0 }),
                json!({ "aliases": {}, "updatedAt": 0 }),
            ),
        };
        map.insert("chains".to_string(), chains);
        map.insert("motionChains".to_string(), motion_chains);
        map.insert("paramAliases".to_string(), param_aliases);
        // 热键表也要给显示窗（用户 2026-12-03）。
        //
        // 以前只有控制台的 `console-state` 带 `hotkeys`，显示窗手里一直是空表 ⇒
        // 重开桌宠 / 重挂模型后，盘上 `enabled: true` 的那几条没有任何人去把效果
        // 重新套到模型上：开关（控制台读盘）显示着「开」，模型却是干净的一张脸。
        // 显示窗才是执行方（引擎在它那儿），所以表必须随 `apply` 一起下发。
        let hotkeys = match pet_model_dir(&cfg.model) {
            Ok(dir) => Value::Array(read_hotkeys(&dir)),
            Err(_) => json!([]),
        };
        map.insert("hotkeys".to_string(), hotkeys);
    }
    value
}

/// 读到并清洗过的「循环常驻动作」清单（动作名，已去重、跳过非法项）。
pub fn idle_motions(model_path: &str) -> Vec<String> {
    let text = model_path.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let Ok(dir) = pet_model_dir(text) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    // 权威读源是单文件 `lunac.pet.json` 的 `idleMotions`（`migrate_model_pet` 会把旧
    // `lunac-live2d/lunac.ui.json` 并进来）；这一键**不存在**才回落旧 sidecar。
    let pet = migrate_model_pet(&dir);
    let items = match pet.get("idleMotions").and_then(Value::as_array) {
        Some(items) => items.clone(),
        None => read_side_array(&dir, SIDECAR_UI, "idleMotions"),
    };
    for item in items {
        let Some(name) = item.as_str().map(str::trim).filter(|v| !v.is_empty()) else {
            continue;
        };
        if !out.iter().any(|existing| existing == name) {
            out.push(name.to_string());
        }
    }
    out
}

/// `idleMotions` 要发的形态：**完整文件路径**（`{"file": path}`）。
///
/// 引擎的 `setIdleMotions` 拿 `d.get(file)` 去 `extraMotions` 的下标表里查；
/// 那个表的键是 `file.path`（完整路径），而旁挂文件里存的是动作**名**。
/// 以前这里直接把名字发出去，`d.get(name)` 恒为 `-1`，于是「循环常驻」整条
/// 被 `filter(i.index >= 0)` 丢掉 —— 勾了没反应就是这个原因。
pub fn idle_motion_files(model_path: &str) -> Vec<Value> {
    let names = idle_motions(model_path);
    if names.is_empty() {
        return Vec::new();
    }
    let Ok(dir) = pet_model_dir(model_path) else {
        return Vec::new();
    };
    let Ok(files) = list_motion_files(&dir.to_string_lossy()) else {
        return Vec::new();
    };
    names
        .iter()
        .filter_map(|name| {
            files
                .iter()
                .find(|file| {
                    file.name == *name
                        || file
                            .path
                            .to_ascii_lowercase()
                            .ends_with(&format!("{}.motion3.json", name.to_ascii_lowercase()))
                })
                // `name` 一起发：页面 / 控制台两处都要能显示这一条叫什么。
                .map(|file| json!({ "file": file.path, "name": file.name, "path": file.path }))
        })
        .collect()
}

/// 单个动作的「循环常驻」开关（`idleMotions` 增删）。返回写盘后的完整清单。
pub fn set_idle_motion_json(model_path: &str, name: &str, on: bool) -> String {
    let dir = match pet_model_dir(model_path) {
        Ok(dir) => dir,
        Err(e) => return json!({ "ok": false, "error": e }).to_string(),
    };
    let name = name.trim();
    if name.is_empty() {
        return json!({ "ok": false, "error": "动作名为空" }).to_string();
    }
    let mut list = idle_motions(model_path);
    let exists = list.iter().any(|item| item == name);
    if on && !exists {
        list.push(name.to_string());
    } else if !on && exists {
        list.retain(|item| item != name);
    }
    let payload = json!({ "idleMotions": list, "updatedAt": now_millis() }).to_string();
    if let Err(e) = write_sidecar(&dir, SIDECAR_UI, &payload) {
        return json!({ "ok": false, "error": e }).to_string();
    }
    // 单文件 `lunac.pet.json` 同步（权威读源）：只写旧 sidecar 的话，下次读到的
    // 还是单文件里那份旧清单，「循环常驻」开关勾了等于没勾。
    if let Err(e) = write_model_pet(&dir, &json!({ "idleMotions": list })) {
        return json!({ "ok": false, "error": e }).to_string();
    }
    json!({ "ok": true, "idleMotions": list }).to_string()
}
/// 发给桌宠 WebView 的 `apply` 消息（配置 + 动作清单）。
pub fn config_payload(cfg: &PetConfig) -> String {
    json!({ "type": "apply", "config": config_with_extra_motions(cfg) }).to_string()
}

/// 动作清单变过（新建 / 恢复 / 改名 / 删除）时的 `apply` 消息：加一个 `reloadModel`
/// 标记，让显示窗把模型从盘上重挂一遍（CMD-055 Item 4）。
///
/// 不重挂的话 `mountLive2D` 只在挂载时把 `extraMotions` 注入 `'Lunac'` 组，
/// 用户新建的动作虽然写进了 `extraMotions`，引擎里那个组还是旧的 —— 点了没反应。
pub fn config_reload_payload(cfg: &PetConfig) -> Value {
    let mut config = config_with_extra_motions(cfg);
    if let Value::Object(map) = &mut config {
        map.insert("reloadModel".to_string(), Value::Bool(true));
    }
    json!({ "type": "apply", "config": config })
}

/// `model3.json` → `FileReferences.Physics` → `physics3.json` 的 `Output[].Destination.Id`。
///
/// 这就是**物理输出参数**：它们每帧被物理写值，动作模板里给它们铺曲线无效
/// （v1 `listPhysicsOutputs` 同口径；「新建动作」默认排除，opt-in 才包含）。
pub fn physics_output_ids(model_path: &str) -> Vec<String> {
    let Ok(dir) = pet_model_dir(model_path) else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(model_path) else {
        return Vec::new();
    };
    let Ok(definition) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let relative = definition
        .get("FileReferences")
        .and_then(|value| value.get("Physics"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if relative.is_empty() {
        return Vec::new();
    }
    let Ok(raw) = std::fs::read_to_string(dir.join(relative)) else {
        return Vec::new();
    };
    let Ok(physics) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    if let Some(settings) = physics.get("PhysicsSettings").and_then(Value::as_array) {
        for setting in settings {
            if let Some(outputs) = setting.get("Output").and_then(Value::as_array) {
                for output in outputs {
                    let Some(id) = output
                        .get("Destination")
                        .and_then(|value| value.get("Id"))
                        .and_then(Value::as_str)
                    else {
                        continue;
                    };
                    let id = id.trim();
                    if !id.is_empty() && !out.iter().any(|existing| existing == id) {
                        out.push(id.to_string());
                    }
                }
            }
        }
    }
    out
}

pub fn physics_outputs_json(model_path: &str) -> String {
    json!({ "ok": true, "ids": physics_output_ids(model_path) }).to_string()
}


// ══════════════════════════════════════════════════════════════════
//  模型定义（`*.model3.json`）校验
// ══════════════════════════════════════════════════════════════════

/// 导入前 / 控制台展示用的模型摘要（对齐 v1 `validateModelFile` 的返回信息）。
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub ok: bool,
    pub version: f64,
    pub textures: usize,
    pub motions: usize,
    pub expressions: usize,
    /// 模型声明的表情名（`FileReferences.Expressions[].Name`）—— 「模型调试」页直接列成按钮。
    pub expression_names: Vec<String>,
    /// 动作组名（`FileReferences.Motions` 的键）。
    pub motion_groups: Vec<String>,
    /// 失败原因 / 成功时的动作组摘要。
    pub reason: String,
}

/// 解析并校验 `*.model3.json`（Cubism 4：`Version >= 3` 且 `FileReferences.Moc` 非空）。
/// **纯逻辑**（除读文件外无副作用），可单测。
pub fn model_info_from_text(text: &str) -> ModelInfo {
    let parsed: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => {
            return ModelInfo {
                reason: "模型定义不是合法 JSON".to_string(),
                ..Default::default()
            }
        }
    };
    let version = parsed
        .get("Version")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let fr = parsed.get("FileReferences");
    let moc = fr
        .and_then(|f| f.get("Moc"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if moc.trim().is_empty() || version < 3.0 {
        return ModelInfo {
            version,
            reason: "这不是 Cubism 4 的模型定义（缺 FileReferences.Moc 或 Version < 3）—— 请选 *.model3.json"
                .to_string(),
            ..Default::default()
        };
    }
    let textures = fr
        .and_then(|f| f.get("Textures"))
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let expressions = fr
        .and_then(|f| f.get("Expressions"))
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let motions_map = fr.and_then(|f| f.get("Motions")).and_then(|v| v.as_object());
    let motions = motions_map.map(|m| m.len()).unwrap_or(0);
    let groups = motions_map
        .map(|m| m.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    // 表情名：引擎的 `model.expression(name)` 按 `Expressions[].Name` 查表（v1 同口径）。
    let expression_names = fr
        .and_then(|f| f.get("Expressions"))
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("Name").and_then(|n| n.as_str()))
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    ModelInfo {
        ok: true,
        version,
        textures,
        motions,
        expressions,
        expression_names,
        motion_groups: groups.clone(),
        reason: if groups.is_empty() {
            "无动作组".to_string()
        } else {
            groups.join(" / ")
        },
    }
}

pub fn read_model_info(path: &std::path::Path) -> ModelInfo {
    match std::fs::read_to_string(path) {
        Ok(text) => model_info_from_text(&text),
        Err(e) => ModelInfo {
            reason: format!("读不到模型文件：{e}"),
            ..Default::default()
        },
    }
}

