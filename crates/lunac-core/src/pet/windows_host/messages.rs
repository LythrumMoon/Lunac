use super::*;

/// 页面的全部消息入口：控制台专属的先分流，其余走显示窗那套。
pub(super) fn handle_page_message(hwnd: HWND, msg: &Value) {
    let kind = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if handle_console_message(hwnd, kind, msg) {
        return;
    }
    handle_display_message(hwnd, kind, msg);
}

/// 控制台页签的消息：返回 `true` 表示「这条已经处理完，不用再看显示窗分支」。
pub(super) fn handle_console_message(hwnd: HWND, kind: &str, msg: &Value) -> bool {
    let _ = hwnd;
    match kind {
        "console-ready" => {
            request_console_state();
            true
        }
        "set-config" => {
            // 控制台改配置：patch 走与 `apply` 相同的合并口径（越界夹紧、未知键保留），
            // 然后广播 `apply` —— 两个窗口看到的是同一份状态。
            let patch = msg.get("patch").cloned().unwrap_or(Value::Null);
            let _ = apply_json(&patch.to_string());
            true
        }
        "reset-pos" => {
            let _ = reset_position();
            true
        }
        "close-console" => {
            close_console();
            true
        }
        "console-drag" => {
            drag_window(hwnd);
            true
        }
        "list-dir" => {
            // 应用内选择器：列目录是阻塞 I/O，丢给独立线程，别卡住窗口线程的
            // 消息泵（否则列盘符期间桌宠自己会僵住）。
            let path = msg
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            std::thread::spawn(move || {
                let listing: Value =
                    serde_json::from_str(&list_dir_json(&path)).unwrap_or(Value::Null);
                post_console(listing);
            });
            true
        }
        "import-model-dir" => {
            let dir = msg.get("dir").and_then(Value::as_str).unwrap_or("").to_string();
            std::thread::spawn(move || {
                let result: Value =
                    serde_json::from_str(&import_model_folder(&dir)).unwrap_or(Value::Null);
                let payload = json!({
                    "type": "imported",
                    "ok": result.get("ok").cloned().unwrap_or(Value::Bool(false)),
                    "model": result.get("model").cloned().unwrap_or(Value::Null),
                    "error": result.get("error").cloned().unwrap_or(Value::Null),
                    "count": result.get("count").cloned().unwrap_or(Value::Null),
                });
                post_console(payload);
                post_console(builtin_console_state());
            });
            true
        }
        "hotkeys-save" => {
            let hotkeys = normalize_hotkeys(msg.get("hotkeys"));
            let root = exe_root();
            let cfg = load_config(&root);
            let (hotkeys, saved) = match pet_model_dir(&cfg.model) {
                Ok(dir) => {
                    // 整表保存**不许顺带改开关**：录键位 / 改动作类型 / 删条目都走这条路，
                    // `enabled` 一律以盘上那条为准（开关只能由 `hotkeys-set-enabled` 改）。
                    let merged = merge_enabled_from_disk(&dir, hotkeys);
                    let ok = persist_hotkeys(&dir, &merged).is_ok();
                    (merged, ok)
                }
                Err(_) => (hotkeys, false),
            };
            // 存完立刻重注册：不重注册的话新录的热键要重启桌宠才生效。
            // CMD-060 Item 1：**必须投消息**给显示窗线程去注册 ——
            // `RegisterHotKey` 是线程级的，在这里（控制台 / 页面线程）调等于白调。
            // 重注册会把内存效果态重置成盘上的开关，所以它必须在盘已写完之后再发。
            if saved {
                notify_window(WM_PET_RELOAD_HOTKEYS, 0);
            }
            post_console(json!({ "type": "hotkeys", "hotkeys": hotkeys, "saved": saved }));
            true
        }
        // 热键：单条开关（用户 2026-12-01）。页面只发这一条要改的条目，
        // 宿主「读盘 → 改那一条 → 写盘」—— 开关之间不可能再互相覆盖。
        "hotkeys-set-enabled" => {
            let root = exe_root();
            let cfg = load_config(&root);
            let id = msg.get("id").and_then(Value::as_str).unwrap_or("");
            let keys = msg.get("keys").and_then(Value::as_str).unwrap_or("");
            let name = msg.get("name").and_then(Value::as_str).unwrap_or("");
            let active = msg.get("enabled") == Some(&Value::Bool(true));
            let result = match pet_model_dir(&cfg.model) {
                Ok(dir) => set_hotkey_enabled(&dir, id, keys, name, active),
                Err(e) => Err(e),
            };
            match result {
                Ok(list) => {
                    // 效果跟着开关走：开 = 立刻套上，关 = 撤回它留下的状态。
                    broadcast_value(json!({
                        "type": "hotkey-toggle",
                        "active": active,
                        "action": msg.get("action").cloned().unwrap_or(Value::Null),
                    }));
                    post_console(json!({ "type": "hotkeys", "hotkeys": list, "saved": true }));
                }
                Err(error) => {
                    post_console(json!({ "type": "hotkeys", "saved": false, "error": error }));
                }
            }
            true
        }
        // 热键：整表开关（用户 2026-12-01：导入进来的热键默认关，老数据也要能一次归零）。
        "hotkeys-set-all" => {
            let root = exe_root();
            let cfg = load_config(&root);
            let active = msg.get("enabled") == Some(&Value::Bool(true));
            let result = match pet_model_dir(&cfg.model) {
                Ok(dir) => set_all_hotkeys_enabled(&dir, active),
                Err(e) => Err(e),
            };
            match result {
                Ok(list) => {
                    // 整表重注册：开关变了，效果基线也得跟着回到新值。
                    notify_window(WM_PET_RELOAD_HOTKEYS, 0);
                    post_console(json!({
                        "type": "hotkeys",
                        "hotkeys": list,
                        "saved": true,
                        "allOff": !active,
                    }));
                }
                Err(error) => {
                    post_console(json!({ "type": "hotkeys", "saved": false, "error": error }));
                }
            }
            true
        }
        "motions-play" => {
            let index = msg.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
            let loop_play = msg.get("loop").and_then(Value::as_bool).unwrap_or(false);
            let duration = msg.get("durationMs").and_then(Value::as_f64).unwrap_or(2600.0);
            let payload = json!({ "type": "motion", "index": index, "loop": loop_play,
                "durationMs": duration });
            broadcast_value(payload);
            true
        }
        // 恢复 lunac_* 默认动作（CMD-035）：只重建「我们自己的」那批动作文件，
        // 作者自带的动作一个都不碰。
        "motions-reset" => {
            let root = exe_root();
            let cfg = load_config(&root);
            let restored = match pet_model_dir(&cfg.model) {
                Ok(dir) => {
                    let target = dir.join(PET_SIDE_DIR).join(PET_MOTIONS_SUBDIR);
                    match std::fs::create_dir_all(&target) {
                        Ok(()) => {
                            let mut ok = 0usize;
                            for (name, ids) in DEFAULT_LUNAC_MOTIONS {
                                let path = target.join(name);
                                if path.exists() {
                                    ok += 1;
                                    continue;
                                }
                                let curves: Vec<Value> = ids
                                    .iter()
                                    .map(|id| {
                                        json!({
                                            "Target": "Parameter",
                                            "Id": id,
                                            // 线性段：类型 0.0 + `[t0, v0, t1, v1]`。
                                            // 从 0 秒 0 值抬到 1 秒 1 值，再回落到
                                            // 2 秒 0 值 —— 一个看得见的点头动作。
                                            "Segments": [0.0, 0.0, 0.0, 1.0, 1.0,
                                                         2.0, 0.0],
                                        })
                                    })
                                    .collect();
                                let template = json!({
                                    "Version": 3,
                                    "Meta": {
                                        "Duration": 2.0,
                                        "Fps": 30.0,
                                        "Loop": false,
                                        "CurveCount": curves.len(),
                                        "TotalSegmentCount": curves.len() * 2,
                                        "TotalPointCount": curves.len() * 3,
                                        "UserDataCount": 0,
                                        "TotalUserDataSize": 0,
                                    },
                                    "Curves": curves,
                                });
                                if std::fs::write(&path, template.to_string()).is_ok() {
                                    ok += 1;
                                }
                            }
                            ok > 0
                        }
                        Err(_) => false,
                    }
                }
                Err(_) => false,
            };
            if restored {
                broadcast_value(config_reload_payload(&cfg));
            }
            post_console(json!({ "type": "motions", "files": {
                "ok": restored, "restored": restored } }));
            post_console(builtin_console_state());
            true
        }
        // 打字速度（气泡逐字数率，v1 的 `speechRate`）：写配置 + 立刻应用到显示窗。
        "speech-rate" => {
            let value = msg.get("value").and_then(Value::as_f64).unwrap_or(2.0);
            let root = exe_root();
            let mut cfg = load_config(&root);
            cfg.extra.insert(
                "speechRate".into(),
                json!(value.clamp(1.0, 4.0)),
            );
            let _ = save_config(&root, &cfg);
            broadcast_value(json!({ "type": "apply",
                "config": config_with_extra_motions(&cfg) }));
            true
        }
        // 热键页的「试一下」：与真按热键**同一条**执行路径。
        //
        // 控制台只是入口：它拿到的 `entry` 里带 `action`，真正要动引擎的是显示窗，
        // 所以这里统一转成 `hotkey-toggle`（`active: true` = 立刻套上）。
        "hotkey-run" => {
            let action = msg
                .get("entry")
                .and_then(|entry| entry.get("action"))
                .cloned()
                .or_else(|| msg.get("action").cloned())
                .unwrap_or(Value::Null);
            if !run_hotkey_host_action(&action) {
                // **必须广播，不能 `post_to_page`**：`post_to_page` 投的是当前窗口
                // 自己的 WebView（`UI` 是线程局部的），而这条消息来自**控制台**线程
                // —— 那样投回去等于把消息还给了控制台，控制台又不挂引擎，
                // 「试一下」永远没反应。显示窗才是执行方。
                broadcast_value(json!({ "type": "hotkey-toggle", "active": true, "action": action }));
            }
            true
        }
        "motions-stop" => {
            broadcast_value(json!({ "type": "motion-stop" }));
            true
        }
        "motions-delete" => {
            let name = msg.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            let root = exe_root();
            let cfg = load_config(&root);
            let removed = match pet_model_dir(&cfg.model) {
                Ok(dir) => {
                    // 名字里带分隔符 / `..` 一律拒掉（页面是可信的，但这个口子
                    // 不该能删别处文件）。
                    let safe = !name.is_empty()
                        && !name.contains(['/', '\\'])
                        && !name.contains("..")
                        && name.to_ascii_lowercase().ends_with(".motion3.json");
                    if !safe {
                        false
                    } else {
                        // **两个位置都找**（CMD-035）：`lunac-live2d/motions/<名字>` 是
                        // 「新建动作」和自建动作的落点，模型根是作者自带的落点。
                        // 只查模型根的话，用户刚新建的动作点「删除」会没反应。
                        let mut removed = false;
                        for target in [
                            dir.join(PET_SIDE_DIR).join(PET_MOTIONS_SUBDIR).join(&name),
                            dir.join(&name),
                        ] {
                            if target.is_file() && target.starts_with(&dir)
                                && std::fs::remove_file(&target).is_ok() {
                                    removed = true;
                                }
                        }
                        removed
                    }
                }
                Err(_) => false,
            };
            if removed {
                broadcast_value(config_reload_payload(&cfg));
            }
            post_console(json!({ "type": "motion-deleted", "ok": removed, "name": name }));
            true
        }
        "chains-play" => {
            let root = exe_root();
            let cfg = load_config(&root);
            let chains = match pet_model_dir(&cfg.model) {
                Ok(dir) => read_chains(&dir),
                Err(_) => Vec::new(),
            };
            let index = msg.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            let loop_play = msg.get("loop").and_then(Value::as_bool).unwrap_or(false);
            if let Some(chain) = chains.get(index) {
                broadcast_value(json!({ "type": "chain", "chain": chain, "loop": loop_play }));
            }
            true
        }
        "chains-stop" => {
            broadcast_value(json!({ "type": "chain-stop" }));
            true
        }
        "proactive-set" => {
            let root = exe_root();
            let mut cfg = load_config(&root);
            let patch = msg.get("patch").cloned().unwrap_or(Value::Null);
            let current = cfg
                .extra
                .get("proactive")
                .cloned()
                .unwrap_or(Value::Null);
            let merged = normalize_proactive(Some(&current), Some(&patch));
            cfg.extra.insert("proactive".into(), merged.clone());
            let _ = save_config(&root, &cfg);
            broadcast_value(json!({ "type": "apply", "config": config_with_extra_motions(&cfg) }));
            true
        }
        "voice-set" => {
            let patch = msg.get("patch").cloned().unwrap_or(Value::Null);
            let payload: Value =
                serde_json::from_str(&crate::pet_voice::set_json(&exe_root(), &patch.to_string()))
                    .unwrap_or(Value::Null);
            post_console(json!({ "type": "voice", "status": payload }));
            true
        }
        "voice-speak" => {
            let text = msg.get("text").and_then(Value::as_str).unwrap_or("").to_string();
            std::thread::spawn(move || {
                let payload: Value = serde_json::from_str(&crate::pet_voice::speak_json(
                    &exe_root(),
                    &text,
                ))
                .unwrap_or(Value::Null);
                post_console(json!({ "type": "voice", "spoken": payload }));
            });
            true
        }
        "persona-load" => {
            post_console(persona_payload_at(&exe_root(), None));
            true
        }
        "persona-activate" => {
            let root = exe_root();
            let id = msg
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            match activate_pet_persona_at(&root, &id) {
                Ok(()) => post_console(persona_payload_at(&root, Some(true))),
                Err(error) => {
                    let mut payload = persona_payload_at(&root, Some(false));
                    payload["error"] = Value::String(error);
                    post_console(payload);
                }
            }
            true
        }
        "persona-save" => {
            let root = exe_root();
            let text = msg.get("text").and_then(Value::as_str).unwrap_or("").to_string();
            let saved = save_persona_text_at(&root, &text).is_ok();
            post_console(persona_payload_at(&root, Some(saved)));
            true
        }
        "memory-load" => {
            post_console(memory_payload());
            true
        }
        "memory-clear" => {
            let kind = msg.get("kind").and_then(Value::as_str).unwrap_or("memory");
            let payload: Value = serde_json::from_str(&crate::memory::clear_pet_list_json(
                &exe_root(),
                kind,
            ))
            .unwrap_or(Value::Null);
            let _ = payload;
            post_console(memory_payload());
            true
        }
        "memory-delete" => {
            let kind = msg.get("kind").and_then(Value::as_str).unwrap_or("memory");
            let text = msg.get("text").and_then(Value::as_str).unwrap_or("");
            let payload: Value = serde_json::from_str(&crate::memory::delete_pet_entry_json(
                &exe_root(),
                kind,
                text,
            ))
            .unwrap_or(Value::Null);
            let _ = payload;
            post_console(memory_payload());
            true
        }
        "model-meta" => {
            // 显示窗上报模型能力（参数 / 表情 / 物理 / 部件）：缓存 + 转给控制台。
            cache_model_meta(msg.get("meta").cloned().unwrap_or(Value::Null));
            true
        }
        "model-meta-load" => {
            // 控制台切到调试页 / 刚打开：把缓存那份回填（可能还是 null）。
            post_console(json!({ "type": "model-meta", "meta": cached_model_meta() }));
            true
        }
        "reset-shape" => {
            reset_shape_now();
            true
        }
        "debug-param" => {
            // 调试页滑条：即时生效但**不落盘**（用户只是试；要记住走「置顶参数」）。
            let id = msg.get("id").and_then(Value::as_str).unwrap_or("");
            let value = msg.get("value").and_then(Value::as_f64).unwrap_or(0.0);
            if !id.is_empty() {
                let _ = debug_json(
                    &json!({ "param": { "id": id, "value": value }, "persist": false })
                        .to_string(),
                );
            }
            true
        }
        "debug-expression" => {
            let name = msg.get("name").and_then(Value::as_str).unwrap_or("");
            // 表情要记住（v1 同口径：按模型持久化，切回旧模型恢复它自己的表情）。
            let _ = debug_json(&json!({ "expression": name }).to_string());
            true
        }
        "shape-preview" => {
            // 控制台正在拖滑条：把预期值直接转给显示窗（不落盘），松手后由 `set-config` 落。
            let shape = msg.get("shape").cloned().unwrap_or(Value::Null);
            let mut out = json!({ "type": "shape" });
            if let Value::Object(map) = &shape {
                for key in ["scale", "rotation", "offsetX", "offsetY"] {
                    if let Some(v) = map.get(key) {
                        if let Value::Object(target) = &mut out {
                            target.insert(key.to_string(), v.clone());
                        }
                    }
                }
            }
            send_page_message(out);
            true
        }
        // CMD-060 Item 1：导入模型后页面要一份新模型的热键表（模型目录刚换过，
        // 页面手里的旧列表属于上一个模型）。
        "hotkeys-load" => {
            let root = exe_root();
            let cfg = load_config(&root);
            let hotkeys = match pet_model_dir(&cfg.model) {
                Ok(dir) => read_hotkeys(&dir),
                Err(_) => Vec::new(),
            };
            post_console(json!({ "type": "hotkeys", "hotkeys": hotkeys }));
            true
        }
        "debug-pin" => {
            // 参数置顶：把「模型 + 参数 + 值」记进配置旁挂的 `debugPins`，
            // 页面每帧把该参数写回这个值（v1「参数置顶」同语义）。
            let param = msg.get("param").and_then(Value::as_str).unwrap_or("").to_string();
            let value = msg.get("value").and_then(Value::as_f64).unwrap_or(0.0);
            let root = exe_root();
            let mut cfg = load_config(&root);
            let mut pins = cfg
                .extra
                .get("debugPins")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let model = cfg.model.clone();
            if !model.is_empty() && !param.is_empty() {
                if !pins.is_object() {
                    pins = json!({});
                }
                if let Value::Object(map) = &mut pins {
                    let entry = map
                        .entry(model.clone())
                        .or_insert_with(|| json!({}));
                    if let Value::Object(per_model) = entry {
                        per_model.insert(param.clone(), json!(value));
                    }
                }
            }
            cfg.extra.insert("debugPins".into(), pins.clone());
            let _ = save_config(&root, &cfg);
            broadcast_value(json!({ "type": "pin-param", "param": param, "value": value }));
            true
        }
        // ── 调试页：`*.exp3.json` / `*.cdi3.json` 清单（CMD-035 Item 3）──
        "debug-files" => {
            let root = exe_root();
            let cfg = load_config(&root);
            let payload: Value = serde_json::from_str(&exp3_files_json(&cfg.model))
                .unwrap_or(Value::Null);
            post_console(json!({ "type": "debug-files", "files": payload }));
            true
        }
        // 参数置顶表整表保存（`lunac.params.json`）＋ 立刻推给显示窗（不用重启）。
        "params-save" => {
            let params = msg
                .get("params")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let root = exe_root();
            let cfg = load_config(&root);
            let saved = match pet_model_dir(&cfg.model) {
                Ok(dir) => write_params(&dir, &params).is_ok(),
                Err(_) => false,
            };
            if saved {
                broadcast_value(json!({ "type": "apply",
                    "config": config_with_extra_motions(&cfg) }));
            }
            post_console(json!({ "type": "params-saved", "ok": saved, "params": params }));
            true
        }
        // 「置顶参数」立即生效（CMD-035）：立刻推 `pin-param` 给显示窗的 `applyPins`。
        "pin-param" => {
            let param = msg.get("param").and_then(Value::as_str).unwrap_or("").to_string();
            let value = msg.get("value").and_then(Value::as_f64).unwrap_or(0.0);
            if param.is_empty() {
                post_console(json!({ "type": "pin-param", "ok": false, "error": "先选一个参数" }));
                return true;
            }
            let root = exe_root();
            let cfg = load_config(&root);
            let mut params = match pet_model_dir(&cfg.model) {
                Ok(dir) => read_params(&dir),
                Err(_) => Vec::new(),
            };
            params.retain(|item| item.get("id").and_then(Value::as_str) != Some(param.as_str()));
            params.push(json!({ "id": param, "value": value }));
            let saved = match pet_model_dir(&cfg.model) {
                Ok(dir) => write_params(&dir, &params).is_ok(),
                Err(_) => false,
            };
            broadcast_value(json!({ "type": "pin-param", "param": param, "value": value }));
            post_console(json!({ "type": "pin-param", "ok": true, "saved": saved,
                "param": param, "value": value, "params": params }));
            true
        }
        // 热键：`.vtube.json` 自动导入（CMD-035 Item 3）。
        "hotkeys-import-vtube" => {
            let file = msg.get("path").and_then(Value::as_str).unwrap_or("").to_string();
            let imported = read_vtube_hotkeys(&file);
            let hotkeys = normalize_hotkeys(Some(&Value::Array(imported.0.clone())));
            let root = exe_root();
            let cfg = load_config(&root);
            let saved = if imported.1.is_empty() {
                match pet_model_dir(&cfg.model) {
                    Ok(dir) => persist_hotkeys(&dir, &hotkeys).is_ok(),
                    Err(_) => false,
                }
            } else {
                false
            };
            post_console(json!({
                "type": "hotkeys",
                "hotkeys": hotkeys,
                "saved": saved,
                "error": imported.1,
                "source": "vtube",
            }));
            true
        }
        // 热键：单条启用 / 停用（旧口径：页面发整表）。留着兼容，但开关一律以
        // 盘上那条为准 —— 否则一次旧快照就能把别条刚打开的开关抹掉。
        "hotkeys-toggle" => {
            let hotkeys = normalize_hotkeys(msg.get("hotkeys"));
            let root = exe_root();
            let cfg = load_config(&root);
            let (hotkeys, saved) = match pet_model_dir(&cfg.model) {
                Ok(dir) => {
                    let merged = merge_enabled_from_disk(&dir, hotkeys);
                    let ok = persist_hotkeys(&dir, &merged).is_ok();
                    (merged, ok)
                }
                Err(_) => (hotkeys, false),
            };
            post_console(json!({ "type": "hotkeys", "hotkeys": hotkeys, "saved": saved }));
            true
        }
        // 热键：恢复默认（空表 = 全部停用，v1 同口径）。
        "hotkeys-reset" => {
            let hotkeys = normalize_hotkeys(Some(&json!([])));
            let root = exe_root();
            let cfg = load_config(&root);
            let saved = match pet_model_dir(&cfg.model) {
                Ok(dir) => persist_hotkeys(&dir, &hotkeys).is_ok(),
                Err(_) => false,
            };
            post_console(json!({ "type": "hotkeys", "hotkeys": hotkeys, "saved": saved,
                "reset": true }));
            true
        }
        // 热键：`hotkeyStates` 主题内状态（按动作名记「开 / 关」，切主题后恢复）。
        "hotkey-states-save" => {
            let states = msg.get("states").cloned().unwrap_or_else(|| json!({}));
            let root = exe_root();
            let mut cfg = load_config(&root);
            cfg.extra.insert("hotkeyStates".into(), states.clone());
            let saved = save_config(&root, &cfg).is_ok();
            post_console(json!({ "type": "hotkey-states", "states": states,
                "saved": saved }));
            true
        }
        // 「新建动作」（CMD-035 Item 3）：按模板生成 `*.motion3.json`。
        "motions-create" => {
            let name = msg.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            let ids: Vec<String> = msg
                .get("ids")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let duration = msg.get("duration").and_then(Value::as_f64).unwrap_or(2.0);
            let value = msg.get("value").and_then(Value::as_f64).unwrap_or(0.0);
            // CMD-061 Item 1：物理参数**默认就包含**（页面上不再有这个开关）。
            // 缺字段即 `true`；显式传 `false` 仍然认（AI / 旧页面还能关掉）。
            let include_physics = msg
                .get("includePhysics")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let root = exe_root();
            let cfg = load_config(&root);
            let payload: Value = serde_json::from_str(&motion_create_json(
                &cfg.model,
                &name,
                &ids,
                duration,
                value,
                include_physics,
            ))
            .unwrap_or(Value::Null);
            post_console(json!({ "type": "motion-created", "result": payload }));
            // 新动作要真的进引擎的 `'Lunac'` 组：重挂一次模型（CMD-055 Item 4）。
            if payload.get("ok") == Some(&Value::Bool(true)) {
                broadcast_value(config_reload_payload(&cfg));
            }
            post_console(builtin_console_state());
            true
        }
        "motions-meta" => {
            let name = msg.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            let root = exe_root();
            let cfg = load_config(&root);
            let payload: Value =
                serde_json::from_str(&motion_meta_json(&cfg.model, &name)).unwrap_or(Value::Null);
            post_console(json!({ "type": "motion-meta", "name": name, "result": payload }));
            true
        }
        "motions-rename" => {
            let from = msg.get("from").and_then(Value::as_str).unwrap_or("").to_string();
            let to = msg.get("to").and_then(Value::as_str).unwrap_or("").to_string();
            let root = exe_root();
            let cfg = load_config(&root);
            let payload: Value =
                serde_json::from_str(&motion_rename_json(&cfg.model, &from, &to))
                    .unwrap_or(Value::Null);
            post_console(json!({ "type": "motion-renamed", "result": payload }));
            // 文件名变了，引擎里的组也得跟着重建（CMD-055 Item 4）。
            if payload.get("ok") == Some(&Value::Bool(true)) {
                broadcast_value(config_reload_payload(&cfg));
            }
            post_console(builtin_console_state());
            true
        }
        // 动作页的「循环常驻」勾选（单个动作粒度）。
        "idle-motion" => {
            let name = msg.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            let on = msg.get("on") == Some(&Value::Bool(true));
            let root = exe_root();
            let cfg = load_config(&root);
            let payload: Value =
                serde_json::from_str(&set_idle_motion_json(&cfg.model, &name, on))
                    .unwrap_or(Value::Null);
            broadcast_value(json!({ "type": "apply",
                "config": config_with_extra_motions(&cfg) }));
            post_console(json!({
                "type": "idle-motions",
                "ok": payload.get("ok").cloned().unwrap_or(Value::Bool(false)),
                // 控制台拿动作**名**比对 `CONS.idleMotions`（完整路径只在显示窗用）。
                "idleMotions": idle_motions(&cfg.model),
            }));
            true
        }
        // 动作链整表保存（新建 / 改 / 删都走这一条）。
        "chains-save" => {
            let chains = msg.get("chains").cloned().unwrap_or_else(|| json!([]));
            let root = exe_root();
            let cfg = load_config(&root);
            let saved = match pet_model_dir(&cfg.model) {
                Ok(dir) => {
                    let list = chains.as_array().cloned().unwrap_or_default();
                    write_chains(&dir, &list).is_ok()
                }
                Err(_) => false,
            };
            post_console(json!({ "type": "chains", "chains": chains, "saved": saved }));
            true
        }
        // 动作链：直接播页面递上来的那条（不必先存盘）。
        "chains-play-steps" => {
            let steps = msg.get("steps").cloned().unwrap_or_else(|| json!([]));
            let loop_play = msg.get("loop").and_then(Value::as_bool).unwrap_or(false);
            if let Some(steps) = steps.as_array() {
                if !steps.is_empty() {
                    broadcast_value(json!({
                        "type": "chain",
                        "chain": { "steps": steps },
                        "loop": loop_play,
                    }));
                }
            }
            true
        }
        // CMD-061 Item 4：每个动作自己的参数链（整表替换，keyed by 动作名）。
        "motion-chains-save" => {
            let data = msg
                .get("motionChains")
                .cloned()
                .unwrap_or_else(|| json!({ "motions": {} }));
            let root = exe_root();
            let cfg = load_config(&root);
            let saved = match pet_model_dir(&cfg.model) {
                Ok(dir) => write_motion_chains(&dir, &data).is_ok(),
                Err(_) => false,
            };
            post_console(json!({
                "type": "motion-chains",
                "motionChains": data,
                "saved": saved,
            }));
            true
        }
        // CMD-061 Item 3：调试参数的自定义别名 / 说明（整表替换）。
        "param-aliases-save" => {
            let aliases = msg
                .get("paramAliases")
                .cloned()
                .unwrap_or_else(|| json!({ "aliases": {} }));
            let root = exe_root();
            let cfg = load_config(&root);
            let saved = match pet_model_dir(&cfg.model) {
                Ok(dir) => write_param_aliases(&dir, &aliases).is_ok(),
                Err(_) => false,
            };
            let payload = match pet_model_dir(&cfg.model) {
                Ok(dir) => read_param_aliases(&dir),
                Err(_) => aliases,
            };
            post_console(json!({
                "type": "param-aliases",
                "paramAliases": payload,
                "saved": saved,
            }));
            true
        }
        // 语音页：拉起 / 停掉 gsv_server（阻塞，丢后台）。
        "voice-start" => {
            std::thread::spawn(|| {
                let payload: Value =
                    serde_json::from_str(&crate::pet_voice::start_service_json(&exe_root()))
                        .unwrap_or(Value::Null);
                post_console(json!({ "type": "voice", "started": payload }));
            });
            true
        }
        "voice-stop" => {
            let payload: Value = serde_json::from_str(&crate::pet_voice::stop_service_json())
                .unwrap_or(Value::Null);
            post_console(json!({ "type": "voice", "stopped": payload }));
            true
        }
        "voice-refresh" => {
            let payload: Value =
                serde_json::from_str(&crate::pet_voice::status_json(&exe_root()))
                    .unwrap_or(Value::Null);
            post_console(json!({ "type": "voice", "status": payload }));
            true
        }
        "voice-pick-audio" => {
            let payload: Value =
                serde_json::from_str(&crate::pet_voice::pick_audio_json())
                    .unwrap_or(Value::Null);
            post_console(json!({ "type": "voice", "picked": payload }));
            true
        }
        // ── GPT-SoVITS 模型下载（CMD-060 Item 7）──────────────────────
        //
        // 下载走插件市场那套「安装闸 + 断点续传」，这里只负责三件事：
        //   1. 后台线程里发车（`fetch_index_with_config` 取索引 →
        //      `install_dependencies_for("pet", …)` 下 `lunac-plugin.json`
        //      里声明的依赖）；
        //   2. 每 400ms 把 `install_state()` 作为 `voice-download-progress` 推给页面；
        //   3. 结束后回 `voice-download-done` + 刷新一份 `voice` 状态。
        "voice-download" => {
            std::thread::spawn(|| {
                let root = exe_root();
                // 下载本身是同步阻塞的：丢到 work 线程，本线程专职 400ms 报一次进度。
                let work = std::thread::spawn(move || {
                    let plugins = crate::plugin_market::plugins_dir(&root);
                    // 包已经在盘上、只缺依赖（用户删过 gsv 目录）：直接读本地清单下依赖，
                    // 不再先拉远程索引，免得旧 WebView 的下载卡在取索引上。
                    crate::plugin_market::install_dependencies_for("pet", &plugins)
                });
                loop {
                    let state = crate::plugin_market::install_state();
                    post_console(
                        json!({ "type": "voice-download-progress", "state": state }),
                    );
                    if work.is_finished() && !state.active {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(400));
                }
                let mut error = String::new();
                let mut ok = match work.join() {
                    Ok(Ok(_)) => true,
                    Ok(Err(e)) => {
                        error = e;
                        false
                    }
                    Err(_) => {
                        error = "下载线程异常退出".to_string();
                        false
                    }
                };
                // 下完再看一眼体检结果：依赖可能「下完了但没解开」。
                let status: Value =
                    serde_json::from_str(&crate::pet_voice::status_json(&exe_root()))
                        .unwrap_or(Value::Null);
                if ok && status.get("assetsReady") != Some(&Value::Bool(true)) {
                    ok = false;
                    error = "依赖已下载，但 GPT-SoVITS 运行包仍未就绪".to_string();
                }
                post_console(json!({ "type": "voice", "status": status }));
                post_console(json!({
                    "type": "voice-download-done",
                    "ok": ok,
                    "error": error,
                }));
            });
            true
        }
        "voice-download-cancel" => {
            crate::plugin_market::cancel_dependency_install();
            post_console(json!({ "type": "voice-download-cancelled" }));
            true
        }
        // 手动下载入口（GitHub / HuggingFace）：只放行 https，其余一律拒绝。
        "voice-open-url" => {
            let url = msg
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let ok = url.len() > 8
                && url.to_ascii_lowercase().starts_with("https://")
                && !url.contains([' ', '"', '\'', '<', '>'])
                && open_external(&url);
            post_console(json!({
                "type": "voice-open-url-done",
                "ok": ok,
                "error": if ok { "" } else { "只允许打开 https 链接" },
            }));
            true
        }
        // 人格 / 成长建议两步走（CMD-035 Item 4）：
        //   第 1 步 `growth-suggest` → 回一条建议正文；
        //   第 2 步用户点「接受」→ `persona-merge` 把它并进人格文件。
        "growth-suggest" => {
            let topic = msg
                .get("topic")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            // 建议正文由 agent 侧写进 `suggestions` 清单（`Remember` 的技能 / 人格
            // 作用域那一份）；这里把**待处理的那几条**取回来给页面填文本框。
            let root = exe_root();
            let pending = crate::memory::list_pet_entries(&root, "suggestions").unwrap_or_default();
            let joined = pending.join("\n\n");
            post_console(json!({
                "type": "growth-suggest",
                "topic": topic,
                "ok": true,
                "pending": pending,
                "suggestion": joined,
                "hint": if pending.is_empty() {
                    "还没有待处理的建议：让 AI 复盘一次，或直接在上面的框里自己写。"
                } else {
                    "下面是要并入人格的内容，确认后点「接受并入人格」。"
                },
            }));
            true
        }
        "persona-merge" => {
            let root = exe_root();
            let suggestion = msg
                .get("suggestion")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let merged: Value = serde_json::from_str(&crate::memory::merge_persona_suggestion_json(
                &root,
                &suggestion,
            ))
            .unwrap_or(Value::Null);
            let ok = merged.get("ok").and_then(Value::as_bool).unwrap_or(false);
            if ok {
                // `merge_persona_suggestion_json` 已经改写了 `.md`：再按新正文同步
                // 激活的桌宠预设，并最后重写一次原文（顺序见 `save_persona_text_at`）。
                let text = read_persona_for(&root);
                let _ = save_persona_text_at(&root, &text);
            }
            let mut payload = persona_payload_at(&root, Some(ok));
            payload["merged"] = merged;
            post_console(payload);
            true
        }
        // 重启 AI（人格改完让它重新读一遍）。
        "restart-ai" => {
            crate::agent::stop();
            let started = crate::agent::start(&exe_root());
            post_console(json!({
                "type": "ai-restarted",
                "ok": started.is_ok(),
                "error": started.err().unwrap_or_default(),
            }));
            true
        }
        "flow-resize-end" => {                // 拖右下角改窗口大小（CMD-035）：页面把最终尺寸交回来，落盘并套用。
            let w = msg.get("winW").and_then(Value::as_f64);
            let h = msg.get("winH").and_then(Value::as_f64);
            if w.is_some() || h.is_some() {
                let mut patch = Map::new();
                if let Some(w) = w {
                    patch.insert("winW".into(), json!(w));
                }
                if let Some(h) = h {
                    patch.insert("winH".into(), json!(h));
                }
                let _ = apply_json(&Value::Object(patch).to_string());
            }
            true
        }
        _ => false,
    }
}

