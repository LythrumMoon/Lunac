//! 桌宠配置类路由：模型目录解析、配置读写、参数/别名、热键/动作/动作链、
//! `host.html` 注入与 Live2D 静态资源服务。

use super::*;

pub(super) fn config_get(root: &Path) -> Response {
    let cfg = pet::load_config(root);
    Response::ok(json!({
        "ok": true,
        "config": pet::config_with_extra_motions(&cfg),
    }))
}

pub(super) fn config_post(root: &Path, body: &[u8]) -> Response {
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

pub(super) fn scan_folder(body: &[u8]) -> Response {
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

pub(super) fn params_get(root: &Path) -> Response {
    let cfg = pet::load_config(root);
    let params = model_dir(&cfg)
        .map(|dir| model_params(&cfg, &dir))
        .unwrap_or_default();
    Response::ok(json!({ "ok": true, "params": params }))
}

pub(super) fn params_post(root: &Path, body: &[u8]) -> Response {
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

pub(super) fn aliases_get(root: &Path) -> Response {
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

pub(super) fn aliases_post(root: &Path, body: &[u8]) -> Response {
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

pub(super) fn physics_outputs(root: &Path) -> Response {
    let cfg = pet::load_config(root);
    json_response(pet::physics_outputs_json(&cfg.model))
}

// ── hotkeys / motions / exp3 ────────────────────────────────────

pub(super) fn hotkeys_get(root: &Path) -> Response {
    let cfg = pet::load_config(root);
    // 权威读源是模型目录的 `lunac.pet.json`：以前的 `read_side_json` 读的是旧侧车
    // `lunac-live2d/lunac.hotkeys.json`，实机上那份停在 `{"hotkeys":[]}` —— 31 条热键全被无视。
    let hotkeys = model_dir(&cfg)
        .map(|dir| pet::read_hotkeys(&dir))
        .unwrap_or_default();
    Response::ok(json!({ "ok": true, "hotkeys": hotkeys }))
}

pub(super) fn hotkeys_post(root: &Path, body: &[u8]) -> Response {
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

pub(super) fn exp3_get(root: &Path) -> Response {
    let cfg = pet::load_config(root);
    json_response(pet::exp3_files_json(&cfg.model))
}

pub(super) fn motions_get(root: &Path) -> Response {
    let cfg = pet::load_config(root);
    json_response(pet::motion_files_json(&cfg.model))
}

pub(super) fn body_model(root: &Path, obj: &Map<String, Value>) -> String {
    obj.get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| pet::load_config(root).model)
}

pub(super) fn motion_create(root: &Path, body: &[u8]) -> Response {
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

pub(super) fn motion_write(root: &Path, body: &[u8]) -> Response {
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

pub(super) fn motion_delete(root: &Path, body: &[u8]) -> Response {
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

pub(super) fn motion_rename(root: &Path, body: &[u8]) -> Response {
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

pub(super) fn motion_idle(root: &Path, body: &[u8]) -> Response {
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

pub(super) fn chains_get(root: &Path) -> Response {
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

pub(super) fn chains_post(root: &Path, body: &[u8]) -> Response {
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

// ── Live2D asset server ─────────────────────────────────────────

pub(super) const HOST_SHIM_TEMPLATE: &str = r#"<script>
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

pub(super) fn build_shim(token: &str) -> String {
    let token_js = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_string());
    HOST_SHIM_TEMPLATE.replace("__TOKEN__", &token_js)
}

pub(super) fn build_host_html(token: &str) -> String {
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

pub(super) fn host_html(target: &str) -> Response {
    let token = query_param(target, "token").unwrap_or_default();
    Response::bytes(
        "200 OK",
        "text/html; charset=utf-8",
        build_host_html(&token).into_bytes(),
    )
}

pub(super) fn forbidden() -> Response {
    Response::bytes(
        "403 Forbidden",
        "text/plain; charset=utf-8",
        b"forbidden".to_vec(),
    )
}

pub(super) fn text_not_found() -> Response {
    Response::bytes(
        "404 Not Found",
        "text/plain; charset=utf-8",
        b"not found".to_vec(),
    )
}

pub(super) fn engine_dirs(root: &Path) -> Vec<PathBuf> {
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

pub(super) fn engine_asset(root: &Path, rest: &str) -> Response {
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

pub(super) fn fs_asset(root: &Path, hex: &str) -> Response {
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
pub(super) fn mouse_hook_post(body: &[u8]) -> Response {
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

/// `GET|POST /api/pet/mouse-hook/poll[?wait=25000]`：取走一次待消费的 `Alt + 右键` 命中（物理坐标）。
///
/// 传 `wait=<ms>`（上限 25000ms）时走 Condvar 长轮询：无事件零 CPU 休眠，命中瞬间立刻返回；
/// 不传或 `wait=0` 时保持原有即时非阻塞轮询语义（兼容既有调用方与单测）。
pub(super) fn mouse_hook_poll(target: &str) -> Response {
    let wait_ms: u64 = target
        .split_once('?')
        .and_then(|(_, q)| {
            q.split('&').find_map(|pair| {
                let (k, v) = pair.split_once('=')?;
                if k == "wait" {
                    v.parse::<u64>().ok()
                } else {
                    None
                }
            })
        })
        .unwrap_or(0)
        .min(25_000);
    let event = if wait_ms > 0 {
        lunac_core::mouse_hook::wait_pending_alt_rclick(std::time::Duration::from_millis(wait_ms))
    } else {
        lunac_core::mouse_hook::take_pending_alt_rclick()
    };
    let event = match event {
        Some((x, y)) => json!({ "x": x, "y": y }),
        None => Value::Null,
    };
    Response::ok(json!({ "ok": true, "event": event }))
}
