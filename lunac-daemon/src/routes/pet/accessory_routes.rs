//! 桌宠挂件（独立 Live2D 模型 / 静态贴图）路由。
//!
//! 持久化在 `<root>/config/pet/accessories.json`（无 BOM 的 UTF-8 JSON，形状
//! `{ "accessories": [...] }`，与前端 `PetAccessoryTab.tsx` 逐字段对齐）；每次保存
//! 后还会通过 `pet::send_page_message` 把整表实时推给显示窗（`accessories-sync`）。

use super::*;

/// 静态贴图后缀（识别为 `kind: "image"`）。
const IMAGE_EXTS: [&str; 5] = ["png", "webp", "gif", "jpg", "jpeg"];
/// 动态联动模式白名单。
const RULE_MODES: [&str; 4] = ["sine", "followHead", "followMouth", "followMouse"];
/// 事件联动的事件名白名单。
const EVENT_NAMES: [&str; 3] = ["touch", "speak", "motion"];

/// `<root>/config/pet/accessories.json`。
pub(super) fn accessories_path(root: &Path) -> PathBuf {
    paths::config_pet_dir(root).join("accessories.json")
}

fn read_text(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    // 手改文件 / 旧工具可能带 BOM：读进来先剥掉，否则 `serde_json` 直接报错。
    Some(text.trim_start_matches('\u{feff}').to_string())
}

fn as_str<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn as_bool(value: &Value, key: &str, fallback: bool) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(fallback)
}

fn as_num(value: &Value, key: &str, fallback: f64) -> f64 {
    match value.get(key) {
        Some(Value::Number(number)) => number.as_f64().filter(|v| v.is_finite()).unwrap_or(fallback),
        Some(Value::String(text)) => text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .unwrap_or(fallback),
        _ => fallback,
    }
}

fn is_image_path(path: &str) -> bool {
    let lower = path.replace('\\', "/").to_ascii_lowercase();
    let file = lower.rsplit('/').next().unwrap_or("").to_string();
    IMAGE_EXTS.iter().any(|ext| file.ends_with(&format!(".{ext}")))
}

/// 文件名去掉指定后缀（`小狐.model3.json` → `小狐`）。
fn file_stem(name: &str, suffix: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(suffix) {
        let keep = name.len() - suffix.len();
        if name.is_char_boundary(keep) {
            return name[..keep].to_string();
        }
    }
    name.to_string()
}

/// 挂件 id 缺省 / 重复时补一个稳定可用的新 id。
fn fresh_id(index: usize) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    format!("acc-{nanos:x}-{index}")
}

/// 字符串数组（`motions` / `expressions`）：字符串原样留，对象原样留，其余丢掉。
fn normalize_string_list(value: Option<&Value>) -> Vec<Value> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_string() || item.is_object())
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// 规范化单条挂件：字段缺失一律补默认值，非法值回退；`path` 为空 ⇒ 这条丢弃。
fn normalize_accessory(raw: &Value, index: usize) -> Option<Value> {
    let path = as_str(raw, "path").trim().to_string();
    if path.is_empty() {
        return None;
    }
    let kind_raw = as_str(raw, "kind").trim().to_ascii_lowercase();
    let kind = if kind_raw == "image" || (kind_raw != "live2d" && is_image_path(&path)) {
        "image"
    } else {
        "live2d"
    };
    let name = match as_str(raw, "name").trim() {
        "" => {
            let file = path.replace('\\', "/");
            let base = file.rsplit('/').next().unwrap_or("").to_string();
            if base.is_empty() {
                "挂件".to_string()
            } else {
                base
            }
        }
        other => other.to_string(),
    };
    let layer = match as_str(raw, "layer").trim() {
        "back" => "back",
        _ => "front",
    };
    let anchor = match as_str(raw, "anchor").trim() {
        "independent" => "independent",
        _ => "followMain",
    };
    let scale = as_num(raw, "scale", 1.0);
    let scale = if scale > 0.0 && scale.is_finite() { scale } else { 1.0 };
    let opacity = as_num(raw, "opacity", 1.0).clamp(0.0, 1.0);

    let params = match raw.get("params") {
        Some(Value::Object(map)) => {
            let mut out = Map::new();
            for (id, value) in map {
                let number = value
                    .as_f64()
                    .or_else(|| value.as_str().and_then(|text| text.trim().parse::<f64>().ok()));
                if let Some(number) = number.filter(|v| v.is_finite()) {
                    out.insert(id.clone(), json!(number));
                }
            }
            Value::Object(out)
        }
        _ => json!({}),
    };

    let dynamic_rules: Vec<Value> = raw
        .get("dynamicRules")
        .and_then(Value::as_array)
        .map(|rules| {
            rules
                .iter()
                .filter_map(|rule| {
                    let param_id = as_str(rule, "paramId").trim().to_string();
                    if param_id.is_empty() {
                        return None;
                    }
                    let mode_raw = as_str(rule, "mode").trim().to_string();
                    let mode = RULE_MODES
                        .iter()
                        .find(|m| **m == mode_raw)
                        .copied()
                        .unwrap_or("sine");
                    let speed = as_num(rule, "speed", 1.0);
                    Some(json!({
                        "paramId": param_id,
                        "mode": mode,
                        "amplitude": as_num(rule, "amplitude", 10.0),
                        "speed": if speed > 0.0 { speed } else { 1.0 },
                        "phase": as_num(rule, "phase", 0.0),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();

    let event_links: Vec<Value> = raw
        .get("eventLinks")
        .and_then(Value::as_array)
        .map(|links| {
            links
                .iter()
                .filter_map(|link| {
                    let event = as_str(link, "event").trim().to_ascii_lowercase();
                    if !EVENT_NAMES.contains(&event.as_str()) {
                        return None;
                    }
                    Some(json!({
                        "event": event,
                        "motion": as_str(link, "motion").trim(),
                        "expression": as_str(link, "expression").trim(),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();

    let id_raw = as_str(raw, "id").trim().to_string();
    let id = if id_raw.is_empty() {
        fresh_id(index)
    } else {
        id_raw
    };

    Some(json!({
        "id": id,
        "name": name,
        "kind": kind,
        "path": path,
        "visible": as_bool(raw, "visible", true),
        "layer": layer,
        "anchor": anchor,
        "offsetX": as_num(raw, "offsetX", 0.0),
        "offsetY": as_num(raw, "offsetY", 0.0),
        "scale": scale,
        "rotation": as_num(raw, "rotation", 0.0),
        "opacity": opacity,
        "idleMotion": as_str(raw, "idleMotion").trim(),
        "motions": normalize_string_list(raw.get("motions")),
        "expressions": normalize_string_list(raw.get("expressions")),
        "params": params,
        "dynamicRules": dynamic_rules,
        "eventLinks": event_links,
    }))
}

/// 整表规范化：丢空路径条目 + 去重 `id`（重复的补新号，避免前端按 id 增量时打架）。
fn normalize_list(items: &[Value]) -> Vec<Value> {
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<Value> = Vec::new();
    for (index, raw) in items.iter().enumerate() {
        let Some(mut item) = normalize_accessory(raw, index) else {
            continue;
        };
        let id = item["id"].as_str().unwrap_or("").to_string();
        if id.is_empty() || seen.iter().any(|existing| existing == &id) {
            if let Some(map) = item.as_object_mut() {
                map.insert("id".to_string(), json!(fresh_id(index)));
            }
        }
        if let Some(id) = item["id"].as_str() {
            seen.push(id.to_string());
        }
        out.push(item);
    }
    out
}

/// 从请求体里取挂件数组：`{ "accessories": [...] }` 优先，也容忍直接一个数组。
fn request_list(body: &[u8]) -> Result<Vec<Value>, Response> {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Err(Response::error("400 Bad Request", error)),
    };
    if let Some(list) = value.as_array() {
        return Ok(list.clone());
    }
    match value.get("accessories").and_then(Value::as_array) {
        Some(list) => Ok(list.clone()),
        None => Err(Response::error("400 Bad Request", "accessories is required")),
    }
}

/// 读盘（缺失 / 坏文件 ⇒ 空表，不报错：桌宠不该因为一份坏 JSON 起不来）。
pub(super) fn load_accessories(root: &Path) -> Vec<Value> {
    let Some(text) = read_text(&accessories_path(root)) else {
        return Vec::new();
    };
    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    let raw = value
        .get("accessories")
        .and_then(Value::as_array)
        .cloned()
        .or_else(|| value.as_array().cloned())
        .unwrap_or_default();
    normalize_list(&raw)
}

/// 落盘：无 BOM 的 UTF-8 JSON（`serde_json::to_string_pretty` 本身不写 BOM）。
fn save_accessories(root: &Path, list: &[Value]) -> Result<(), String> {
    let path = accessories_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let text = serde_json::to_string_pretty(&json!({ "accessories": list }))
        .map_err(|error| error.to_string())?;
    std::fs::write(path, text).map_err(|error| error.to_string())
}

// ── 路由 ────────────────────────────────────────────────────────

pub(super) fn accessories_get(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "accessories": load_accessories(root) }))
}

pub(super) fn accessories_post(root: &Path, body: &[u8]) -> Response {
    let raw = match request_list(body) {
        Ok(list) => list,
        Err(response) => return response,
    };
    let list = normalize_list(&raw);
    if let Err(error) = save_accessories(root, &list) {
        return Response::error("500 Internal Server Error", error);
    }
    // 实时推给显示窗：增删改一条挂件都要立刻生效，不必等下一次轮询。
    pet::send_page_message(json!({ "type": "accessories-sync", "accessories": list }));
    Response::ok(json!({ "ok": true, "accessories": list }))
}

// ── 扫描 ────────────────────────────────────────────────────────

/// `*.motion3.json` / `*.exp3.json` → `{ file, path, name }`（与 `extraMotions`
/// / `extraExpressions` 同形，引擎直接能吃）。
fn refs_from(paths: &[Value], suffix: &str) -> Vec<Value> {
    let mut out: Vec<Value> = paths
        .iter()
        .filter_map(Value::as_str)
        .map(|path| {
            let base = path.replace('\\', "/");
            let file = base.rsplit('/').next().unwrap_or(path).to_string();
            json!({
                "file": path,
                "path": path,
                "name": file_stem(&file, suffix),
            })
        })
        .collect();
    out.sort_by(|a, b| {
        let left = a["name"].as_str().unwrap_or("");
        let right = b["name"].as_str().unwrap_or("");
        left.cmp(right)
    });
    out
}

/// 扫 `model3` 所在目录（递归）拿动作与表情清单。
fn collections_for(model3: &str) -> (Vec<Value>, Vec<Value>) {
    let dir = Path::new(model3)
        .parent()
        .map(|parent| parent.to_string_lossy().to_string())
        .unwrap_or_default();
    if dir.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let Ok(scan) = pet::scan_model_folder(&dir) else {
        return (Vec::new(), Vec::new());
    };
    let pick = |key: &str| -> Vec<Value> {
        scan.get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    (
        refs_from(&pick("motion3"), ".motion3.json"),
        refs_from(&pick("exp3"), ".exp3.json"),
    )
}

/// 显示名：模型取 `*.model3.json` 之前的部分，贴图取文件名（去后缀）。
fn display_name(path: &str, is_image: bool) -> String {
    let base = path.replace('\\', "/");
    let file = base.rsplit('/').next().unwrap_or(path).to_string();
    if is_image {
        match file.rfind('.') {
            Some(cut) if cut > 0 => file[..cut].to_string(),
            _ => file,
        }
    } else {
        file_stem(&file, ".model3.json")
    }
}

pub(super) fn accessories_scan(body: &[u8]) -> Response {
    let obj = match request_object(body) {
        Ok(map) => map,
        Err(response) => return response,
    };
    let Some(path) = obj.get("path").and_then(Value::as_str).map(str::trim) else {
        return Response::error("400 Bad Request", "path is required");
    };
    if path.is_empty() {
        return Response::error("400 Bad Request", "path is required");
    }
    let target = Path::new(path);
    if target.is_dir() {
        // 目录：第一个 `*.model3.json` 当作挂件本体，动作 / 表情从它的目录扫。
        let scan = match pet::scan_model_folder(path) {
            Ok(scan) => scan,
            Err(error) => return Response::ok(json!({ "ok": false, "error": error })),
        };
        let model3 = scan
            .get("model3")
            .and_then(Value::as_array)
            .and_then(|list| list.iter().filter_map(Value::as_str).next())
            .unwrap_or("")
            .to_string();
        if model3.is_empty() {
            return Response::ok(json!({ "ok": false, "error": "目录里没有 *.model3.json" }));
        }
        let (motions, expressions) = collections_for(&model3);
        return Response::ok(json!({
            "ok": true,
            "kind": "live2d",
            "path": model3,
            "name": display_name(&model3, false),
            "motions": motions,
            "expressions": expressions,
        }));
    }
    if is_image_path(path) {
        return Response::ok(json!({
            "ok": true,
            "kind": "image",
            "path": path,
            "name": display_name(path, true),
            "motions": [],
            "expressions": [],
        }));
    }
    if path.to_ascii_lowercase().ends_with(".model3.json") {
        let (motions, expressions) = collections_for(path);
        return Response::ok(json!({
            "ok": true,
            "kind": "live2d",
            "path": path,
            "name": display_name(path, false),
            "motions": motions,
            "expressions": expressions,
        }));
    }
    Response::ok(json!({ "ok": false, "error": "不支持的挂件文件（需要目录 / *.model3.json / 图片）" }))
}

// ── 单参 / 动作调试派发 ─────────────────────────────────────────

pub(super) fn accessories_trigger(body: &[u8]) -> Response {
    let obj = match request_object(body) {
        Ok(map) => map,
        Err(response) => return response,
    };
    let Some(id) = obj.get("id").and_then(Value::as_str).map(str::trim) else {
        return Response::error("400 Bad Request", "id is required");
    };
    if id.is_empty() {
        return Response::error("400 Bad Request", "id is required");
    }
    let mut message = Map::new();
    message.insert("type".to_string(), json!("accessory-trigger"));
    message.insert("id".to_string(), json!(id));
    for key in ["motion", "expression", "paramId"] {
        if let Some(text) = obj.get(key).and_then(Value::as_str) {
            let text = text.trim();
            if !text.is_empty() {
                message.insert(key.to_string(), json!(text));
            }
        }
    }
    if let Some(value) = obj.get("value").and_then(Value::as_f64) {
        if value.is_finite() {
            message.insert("value".to_string(), json!(value));
        }
    }
    pet::send_page_message(Value::Object(message));
    Response::ok(json!({ "ok": true, "id": id }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "lunac-pet-acc-{name}-{}-{}",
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
    fn accessories_round_trip_through_disk() {
        let root = temp_root("roundtrip");
        let body = json!({
            "accessories": [{
                "id": "acc-fox",
                "name": "肩头小狐",
                "kind": "live2d",
                "path": "D:/models/fox/model3.json",
                "layer": "back",
                "anchor": "independent",
                "offsetX": 12,
                "offsetY": -8,
                "scale": 0.5,
                "opacity": 3,
                "params": { "ParamAngleX": 5, "bad": "x" },
                "dynamicRules": [
                    { "paramId": "ParamAngleZ", "mode": "sine", "amplitude": 10, "speed": 1.0 },
                    { "paramId": "", "mode": "sine" }
                ],
                "eventLinks": [
                    { "event": "touch", "motion": "tap", "expression": "" },
                    { "event": "nope", "motion": "x" }
                ]
            }, { "name": "缺路径的挂件" }]
        });
        let saved = accessories_post(&root, body.to_string().as_bytes());
        assert_eq!(saved.status, "200 OK");
        assert!(saved.body.contains("acc-fox"), "{}", saved.body);

        // 落盘文件：无 BOM，形状 `{ "accessories": [...] }`。
        let raw = std::fs::read(accessories_path(&root)).unwrap();
        assert_ne!(raw.first().copied(), Some(0xEF), "不许写 BOM");
        let on_disk: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(on_disk["accessories"].as_array().unwrap().len(), 1);

        // 读回来：规范化后的默认值都在。
        let loaded = load_accessories(&root);
        assert_eq!(loaded.len(), 1);
        let item = &loaded[0];
        assert_eq!(item["id"], "acc-fox");
        assert_eq!(item["name"], "肩头小狐");
        assert_eq!(item["kind"], "live2d");
        assert_eq!(item["visible"], true);
        assert_eq!(item["layer"], "back");
        assert_eq!(item["anchor"], "independent");
        assert_eq!(item["offsetX"], 12.0);
        assert_eq!(item["offsetY"], -8.0);
        assert_eq!(item["scale"], 0.5);
        assert_eq!(item["opacity"], 1.0, "opacity 必须夹到 0..1");
        assert_eq!(item["params"], json!({ "ParamAngleX": 5.0 }));
        assert_eq!(item["dynamicRules"].as_array().unwrap().len(), 1);
        assert_eq!(item["dynamicRules"][0]["paramId"], "ParamAngleZ");
        assert_eq!(item["eventLinks"].as_array().unwrap().len(), 1);
        assert_eq!(item["eventLinks"][0]["event"], "touch");

        let response = accessories_get(&root);
        assert_eq!(response.status, "200 OK");
        assert!(response.body.contains("肩头小狐"), "{}", response.body);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn scan_directory_finds_model_motions_and_expressions() {
        let root = temp_root("scan");
        let dir = root.join("fox");
        std::fs::create_dir_all(dir.join("motions")).unwrap();
        std::fs::create_dir_all(dir.join("expressions")).unwrap();
        let model = dir.join("fox.model3.json");
        std::fs::write(&model, "{}").unwrap();
        std::fs::write(dir.join("motions").join("idle.motion3.json"), "{}").unwrap();
        std::fs::write(dir.join("expressions").join("smile.exp3.json"), "{}").unwrap();

        let body = json!({ "path": model.to_string_lossy() }).to_string();
        let response = accessories_scan(body.as_bytes());
        let value: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(value["ok"], true, "{}", response.body);
        assert_eq!(value["kind"], "live2d");
        assert_eq!(value["name"], "fox");
        assert_eq!(value["motions"].as_array().unwrap().len(), 1);
        assert_eq!(value["motions"][0]["name"], "idle");
        assert_eq!(value["expressions"].as_array().unwrap().len(), 1);
        assert_eq!(value["expressions"][0]["name"], "smile");

        // 目录入口：自动挑第一个 `*.model3.json`。
        let dir_body = json!({ "path": dir.to_string_lossy() }).to_string();
        let dir_value: Value =
            serde_json::from_str(&accessories_scan(dir_body.as_bytes()).body).unwrap();
        assert_eq!(dir_value["ok"], true);
        assert_eq!(dir_value["kind"], "live2d");
        assert!(dir_value["path"].as_str().unwrap().ends_with("fox.model3.json"));
        assert_eq!(dir_value["motions"].as_array().unwrap().len(), 1);

        // 静态贴图入口。
        let image = root.join("shoulder.png");
        std::fs::write(&image, "x").unwrap();
        let image_body = json!({ "path": image.to_string_lossy() }).to_string();
        let image_value: Value =
            serde_json::from_str(&accessories_scan(image_body.as_bytes()).body).unwrap();
        assert_eq!(image_value["ok"], true);
        assert_eq!(image_value["kind"], "image");
        assert_eq!(image_value["name"], "shoulder");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn trigger_requires_id_and_accepts_optional_fields() {
        let bad = accessories_trigger(b"{}");
        assert_eq!(bad.status, "400 Bad Request");
        let ok = accessories_trigger(
            json!({ "id": "acc-1", "motion": "idle", "paramId": "ParamAngleX", "value": 3 })
                .to_string()
                .as_bytes(),
        );
        assert_eq!(ok.status, "200 OK");
        assert!(ok.body.contains("acc-1"), "{}", ok.body);
    }
}
