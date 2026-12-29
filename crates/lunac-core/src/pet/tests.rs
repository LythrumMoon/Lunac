use super::*;

#[test]
fn config_defaults_match_v1_window() {
    let cfg = parse_config("{}");
    assert_eq!(cfg.scale, 1.0);
    assert_eq!(cfg.win_w, 320.0);
    assert_eq!(cfg.win_h, 510.0);
    assert!(!cfg.click_through);
    assert!(cfg.topmost);
    assert!(cfg.visible);
}

#[test]
fn config_normalize_clamps_and_keeps_v1_fields() {
    let cfg = parse_config(
        r#"{"scale":99,"rotation":-999,"winW":1,"winH":99999,
            "expressions":{"C:/m.model3.json":"smile"},"tts":true,
            "clickThrough":true,"image":" C:/a.png ","model":"  "}"#,
    );
    assert_eq!(cfg.scale, 1.0); // 越界回落 1（与 v1 loadConfig 同口径）
    assert_eq!(cfg.rotation, -180.0);
    assert_eq!(cfg.win_w, 160.0);
    assert_eq!(cfg.win_h, 1200.0);
    assert_eq!(cfg.image, "C:/a.png");
    assert!(cfg.model.is_empty());
    assert!(cfg.click_through);
    // v1 的其它字段原样保留（不能因为 v2 不认识就抹掉）。
    assert!(cfg.extra.contains_key("expressions"));
    assert_eq!(cfg.extra.get("tts"), Some(&Value::Bool(true)));
}

#[test]
fn config_roundtrip_keeps_field_names() {
    let cfg = parse_config(r#"{"image":"C:/pet.gif","clickThrough":false}"#);
    let text = serde_json::to_string(&cfg).unwrap();
    assert!(text.contains("\"clickThrough\""));
    assert!(text.contains("\"winW\""));
    let again = parse_config(&text);
    assert_eq!(again.image, "C:/pet.gif");
}

/// Batch 21：桌宠思考力度只认三档，默认 `low`。
#[test]
fn pet_thinking_effort_defaults_to_low_and_only_accepts_three_values() {
    assert_eq!(parse_config("{}").pet_thinking_effort, "low");
    for ok in ["off", "low", "medium", " MEDIUM "] {
        assert_eq!(
            parse_config(&format!(r#"{{"petThinkingEffort":"{ok}"}}"#)).pet_thinking_effort,
            normalize_pet_thinking_effort(ok),
        );
    }
    assert_eq!(
        parse_config(r#"{"petThinkingEffort":"high"}"#).pet_thinking_effort,
        "low",
        "high 不在桌宠三档里，必须回落 low"
    );
    assert_eq!(
        parse_config(r#"{"petThinkingEffort":""}"#).pet_thinking_effort,
        "low"
    );
    assert_eq!(normalize_pet_thinking_effort(" Off "), "off");
    assert_eq!(normalize_pet_thinking_effort("bogus"), "low");
}

#[test]
fn proactive_defaults_match_v1() {
    let value = normalize_proactive(None, None);
    assert_eq!(value["enabled"], Value::Bool(false));
    assert_eq!(value["intervalMin"], 30);
    assert_eq!(value["dailyCap"], 20);
    assert_eq!(value["screenPollSec"], 20);
    assert_eq!(value["screenMinGapSec"], 600);
    assert_eq!(value["screenDiff"], 12);
    assert_eq!(value["date"], "");
    assert_eq!(value["used"], 0);
}

#[test]
fn proactive_clamps_numbers_and_merges_patch() {
    let current = json!({"enabled": true, "intervalMin": 45, "dailyCap": 20,
        "date": "2026-11-15", "used": 3});
    let value = normalize_proactive(
        Some(&current),
        Some(&json!({"intervalMin": 0, "screenDiff": 999, "dailyCap": -5})),
    );
    // 数字越界 ⇒ 夹到区间；未出现在 patch 里的字段沿用盘上值。
    assert_eq!(value["enabled"], Value::Bool(true));
    assert_eq!(value["intervalMin"], 1);
    assert_eq!(value["dailyCap"], 0);
    assert_eq!(value["screenDiff"], 64);
    assert_eq!(value["date"], "2026-11-15");
    assert_eq!(value["used"], 3);
}

#[test]
fn proactive_migrates_legacy_keys_and_resets_used() {
    let current = json!({"date": "2026-11-15", "used": 7});
    let value = normalize_proactive(
        Some(&current),
        Some(&json!({"autoShot": true, "screenWatchSec": 60, "used": 0})),
    );
    assert_eq!(value["enabled"], Value::Bool(true));
    assert_eq!(value["screenPollSec"], 60);
    // 旧键不会留在输出里（迁移即收敛）。
    assert!(value.get("autoShot").is_none());
    assert!(value.get("screenWatchSec").is_none());
    assert_eq!(value["used"], 0);
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "lunac-pet-test-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn motion_file_name_rejects_paths_and_wrong_suffix() {
    assert!(motion_file_name("a.motion3.json").is_ok());
    assert!(motion_file_name("../a.motion3.json").is_err());
    assert!(motion_file_name("sub/a.motion3.json").is_err());
    assert!(motion_file_name("a.json").is_err());
}

/// 热键的分层表情走 `setExpressionLayer`，引擎那条路只读小写 `id / value / blend`；
/// exp3 原文是大写。这里补别名，两条读法都要能读到同一份参数。
#[test]
fn exp3_parameters_get_lowercase_aliases_for_expression_layers() {
    let source = r#"{"Type":"Live2D Expression","Parameters":[
        {"Id":"fase142","Value":1.0,"Blend":"Add"}]}"#;
    let out = normalize_exp3_parameter_keys(
        std::path::Path::new("x.exp3.json"),
        source.as_bytes().to_vec(),
    );
    let doc: Value = serde_json::from_slice(&out).unwrap();
    let param = &doc["Parameters"][0];
    // 大写原样保留（Live2D 库自己那条解析路径还要用它）。
    assert_eq!(param["Id"], json!("fase142"));
    assert_eq!(param["Value"], json!(1.0));
    assert_eq!(param["Blend"], json!("Add"));
    // 小写别名补齐。
    assert_eq!(param["id"], json!("fase142"));
    assert_eq!(param["value"], json!(1.0));
    assert_eq!(param["blend"], json!("Add"));

    // 不是 exp3 ⇒ 一个字节都不改。
    let plain = normalize_exp3_parameter_keys(
        std::path::Path::new("model3.json"),
        source.as_bytes().to_vec(),
    );
    assert_eq!(plain, source.as_bytes());

    // 坏 JSON / 没 Parameters ⇒ 原样返回，不 panic。
    let broken = b"not json".to_vec();
    assert_eq!(
        normalize_exp3_parameter_keys(std::path::Path::new("a.exp3.json"), broken.clone()),
        broken
    );
    let no_params = br#"{"Parameters":[]}"#.to_vec();
    assert_eq!(
        normalize_exp3_parameter_keys(
            std::path::Path::new("a.exp3.json"),
            no_params.clone()
        ),
        no_params
    );
}

#[test]
fn motion_listing_is_recursive_and_sorted_by_path() {
    let dir = temp_dir("motion-list");
    let model = dir.join("m.model3.json");
    std::fs::write(&model, "{}").unwrap();
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("b.motion3.json"), "{}").unwrap();
    std::fs::write(dir.join("sub").join("a.motion3.json"), "{}").unwrap();
    std::fs::write(dir.join("ignore.json"), "{}").unwrap();
    let files = list_motion_files(&dir.to_string_lossy()).unwrap();
    let names: Vec<String> = files.iter().map(|file| file.name.clone()).collect();
    assert_eq!(names, vec!["b".to_string(), "a".to_string()]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn motion_write_rename_delete_round_trip() {
    let dir = temp_dir("motion-ops");
    let model = dir.join("m.model3.json");
    std::fs::write(&model, "{}").unwrap();
    let model_text = model.to_string_lossy().to_string();

    let written = motion_write_json(&model_text, "gen.motion3.json", "{}");
    let value: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(value["ok"], Value::Bool(true));
    // 同名再建 ⇒ 拒绝（不覆盖用户 / 作者的动作）。
    let again: Value =
        serde_json::from_str(&motion_write_json(&model_text, "gen.motion3.json", "{}"))
            .unwrap();
    assert_eq!(again["ok"], Value::Bool(false));

    let renamed: Value = serde_json::from_str(&motion_rename_json(
        &model_text,
        "gen.motion3.json",
        "renamed.motion3.json",
    ))
    .unwrap();
    assert_eq!(renamed["ok"], Value::Bool(true));
    assert!(dir
        .join("lunac-live2d")
        .join("motions")
        .join("renamed.motion3.json")
        .is_file());

    let deleted: Value =
        serde_json::from_str(&motion_delete_json(&model_text, "renamed.motion3.json"))
            .unwrap();
    assert_eq!(deleted["ok"], Value::Bool(true));
    let files = list_motion_files(&dir.to_string_lossy()).unwrap();
    assert!(files.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// `motions-delete` 必须能删 `lunac-live2d/motions/` 里的动作（CMD-035）。
///
/// 回归：只查模型根的话，「新建动作」刚生成的文件点「删除」会没反应。
#[test]
fn motion_delete_reaches_the_sidecar_motions_folder() {
    let dir = temp_dir("motion-delete-side");
    let model = dir.join("m.model3.json");
    std::fs::write(&model, "{}").unwrap();
    let model_text = model.to_string_lossy().to_string();
    let side = dir.join("lunac-live2d").join("motions");
    std::fs::create_dir_all(&side).unwrap();
    let target = side.join("lunac_idle.motion3.json");
    std::fs::write(&target, "{}").unwrap();
    // 作者自带的动作（在模型根）：同样要能删。
    let root_level = dir.join("author.motion3.json");
    std::fs::write(&root_level, "{}").unwrap();

    assert!(target.is_file() && root_level.is_file());

    let deleted: Value =
        serde_json::from_str(&motion_delete_json(&model_text, "lunac_idle.motion3.json"))
            .unwrap();
    assert_eq!(deleted["ok"], Value::Bool(true), "sidecar 动作应能删除：{deleted}");
    assert!(!target.exists());

    let deleted: Value =
        serde_json::from_str(&motion_delete_json(&model_text, "author.motion3.json")).unwrap();
    assert_eq!(deleted["ok"], Value::Bool(true));
    assert!(!root_level.exists());

    // 路径穿越仍然被拒。
    let bad: Value =
        serde_json::from_str(&motion_delete_json(&model_text, "../evil.motion3.json")).unwrap();
    assert_eq!(bad["ok"], Value::Bool(false));

    let _ = std::fs::remove_dir_all(&dir);
}

/// VTube 导入：只映射动作类热键，其余类型丢弃；坏文件报可读错误。
#[test]
fn vtube_import_keeps_motion_hotkeys_and_rejects_broken_files() {
    let dir = temp_dir("vtube");
    let file = dir.join("export.vtube.json");
    std::fs::write(
        &file,
        serde_json::json!({
            "hotkeys": [
                { "name": "挥手", "action": "TriggerAnimation", "file": "motions/挥手.motion3.json" },
                { "name": "开网页", "action": "OpenWebsite" },
                { "name": "无动作字段" },
            ]
        })
        .to_string(),
    )
    .unwrap();
    let (items, error) = read_vtube_hotkeys(&file.to_string_lossy());
    assert!(error.is_empty(), "不该报错：{error}");
    assert_eq!(items.len(), 1, "只留动作类：{items:?}");
    assert_eq!(items[0]["name"], json!("挥手"), "文件名应去掉目录与后缀");
    assert_eq!(items[0]["actionType"], json!("motion"));

    // 坏 JSON / 不存在的文件：条目为空 + 可读错误（不 panic）。
    let broken = dir.join("broken.vtube.json");
    std::fs::write(&broken, "{{{").unwrap();
    let (items, error) = read_vtube_hotkeys(&broken.to_string_lossy());
    assert!(items.is_empty() && !error.is_empty());
    let (items, error) = read_vtube_hotkeys("Z:/nope/none.vtube.json");
    assert!(items.is_empty() && !error.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

/// AI 动作桥：只认 6 种类型，`value` 非有限数就不带（JSON 里不能出现 NaN）。
#[test]
fn ai_action_validates_action_and_omits_nan_value() {
    let bad: Value = serde_json::from_str(&ai_action_json("artmesh", "x", 1.0)).unwrap();
    assert_eq!(bad["ok"], Value::Bool(false));
    assert!(bad["error"].as_str().unwrap().contains("artmesh"));

    let empty: Value = serde_json::from_str(&ai_action_json("motion", "  ", 0.0)).unwrap();
    assert_eq!(empty["ok"], Value::Bool(false));

    // 窗口没开：报 ok=false 但仍是合法响应（不 panic、不排队）。
    let closed: Value = serde_json::from_str(&ai_action_json("param", "ParamAngleX", 0.5))
        .unwrap();
    assert_eq!(closed["ok"], Value::Bool(false));
    assert_eq!(closed["error"], json!("桌宠窗没开"));

    // 合法类型一律被接受（ok 只表示「投出去了」，不表示真的命中了名字）。
    for action in ["auto", "hotkey", "motion", "param", "expression", "artmeshColor", "chain"] {
        let value: Value = serde_json::from_str(&ai_action_json(action, "x", f64::NAN)).unwrap();
        assert!(value.get("ok").is_some(), "{action} 应被接受：{value}");
    }
}

/// 参数置顶表：读 / 写 / 坏值丢弃（`lunac.params.json`）。
#[test]
fn params_round_trip_and_drop_broken_entries() {
    let dir = temp_dir("params-rt");
    let model = dir.join("m.model3.json");
    std::fs::write(&model, "{}").unwrap();

    assert!(read_params(&dir).is_empty(), "缺文件应是空表");

    write_params(
        &dir,
        &[
            json!({ "id": "ParamAngleX", "value": 12.0 }),
            json!({ "id": "  ", "value": 1.0 }),
            json!({ "value": 3.0 }),
        ],
    )
    .unwrap();
    let params = read_params(&dir);
    assert_eq!(params.len(), 1, "空 id / 缺 id 应被丢弃：{params:?}");
    assert_eq!(params[0]["id"], json!("ParamAngleX"));
    assert_eq!(params[0]["value"], json!(12.0));
    // 落点必须是 `lunac-live2d/lunac.params.json`（与 v1 同名）。
    assert!(dir
        .join("lunac-live2d")
        .join(SIDECAR_PARAMS)
        .is_file());

    // 坏 JSON ⇒ 空表（不 panic）。
    // 单文件 `lunac.pet.json` 的 `pinnedParams` 是权威读源：不移掉的话坏 sidecar
    // 根本轮不到，读回来的还是生效的旧条目。
    let _ = std::fs::remove_file(dir.join("lunac.pet.json"));
    std::fs::write(dir.join("lunac-live2d").join(SIDECAR_PARAMS), "{{{").unwrap();
    assert!(read_params(&dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn side_files_migrate_from_legacy_root() {        let dir = temp_dir("side-migrate");
    let model = dir.join("m.model3.json");
    std::fs::write(&model, "{}").unwrap();
    let model_text = model.to_string_lossy().to_string();
    let legacy = dir.join("lunac.hotkeys.json");
    std::fs::write(&legacy, "{\"version\":1}").unwrap();

    let text = read_side_file(&model_text, "lunac.hotkeys.json", "热键文件")
        .unwrap()
        .unwrap();
    assert_eq!(text, "{\"version\":1}");
    // 旧位置搬走，新位置落地；再次读取仍命中同一份。
    assert!(!legacy.is_file());
    assert!(dir
        .join("lunac-live2d")
        .join("lunac.hotkeys.json")
        .is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn model_info_accepts_cubism4() {
    let info = model_info_from_text(
        r#"{"Version":4,"FileReferences":{"Moc":"a.moc3","Textures":["t0.png"],
            "Expressions":[{"File":"e.exp3.json","Name":"smile"}],
            "Motions":{"Idle":[{"File":"i.motion3.json"}]}}}"#,
    );
    assert!(info.ok);
    assert_eq!(info.version, 4.0);
    assert_eq!(info.textures, 1);
    assert_eq!(info.motions, 1);
    assert_eq!(info.expressions, 1);
    assert_eq!(info.expression_names, vec!["smile".to_string()]);
    assert_eq!(info.motion_groups, vec!["Idle".to_string()]);
    assert_eq!(info.reason, "Idle");
}

#[test]
fn model_info_rejects_old_or_broken_definitions() {
    let old = model_info_from_text(r#"{"Version":2,"FileReferences":{"Moc":"a.moc3"}}"#);
    assert!(!old.ok);
    assert!(old.reason.contains("Cubism 4"));
    let bad = model_info_from_text("not json");
    assert!(!bad.ok);
    assert_eq!(bad.reason, "模型定义不是合法 JSON");
}

// ── CMD-018：缩放两位小数 / 热键归一化 / 广播分流 / 控制台数据面 ──

#[test]
fn round_scale_keeps_two_decimals() {
    // 滚轮连乘会攒出 1.2300000000000002 这种尾巴，必须夹到两位。
    assert_eq!(round_scale(1.2300000000000002), 1.23);
    assert_eq!(round_scale(0.1 + 0.2), 0.3);
    assert_eq!(round_scale(1.005), 1.01);
    assert_eq!(round_scale(2.0), 2.0);
    // 非有限值回落到 1（和 normalize 里的越界口径一致）。
    assert_eq!(round_scale(f64::NAN), 1.0);
    assert_eq!(round_scale(f64::INFINITY), 1.0);
}

#[test]
fn normalize_persists_scale_with_two_decimals() {
    let cfg = parse_config(r#"{"scale":1.234567}"#);
    assert_eq!(cfg.scale, 1.23);
    let text = serde_json::to_string(&cfg).unwrap();
    assert!(text.contains("\"scale\":1.23"), "实际落盘：{text}");
    // 边界不受影响：0.4 / 8 两个端点仍按 clamp 保留。
    assert_eq!(parse_config(r#"{"scale":0.4}"#).scale, 0.4);
    assert_eq!(parse_config(r#"{"scale":8}"#).scale, 8.0);
}

#[test]
fn hotkey_normalize_orders_modifiers_canonically() {
    assert_eq!(
        hotkey_normalize(&["shift", "ctrl"], "Numpad1").as_deref(),
        Some("Ctrl+Shift+Numpad1")
    );
    assert_eq!(
        hotkey_normalize(&["Alt", "Ctrl"], "F5").as_deref(),
        Some("Ctrl+Alt+F5")
    );
    // 主键缺失 / 只有修饰键 ⇒ 不是一条有效热键。
    assert_eq!(hotkey_normalize(&["Ctrl"], ""), None);
    assert_eq!(hotkey_normalize(&[], "Ctrl"), None);
    // 重复修饰键只留一份。
    assert_eq!(
        hotkey_normalize(&["Ctrl", "Ctrl"], "A").as_deref(),
        Some("Ctrl+A")
    );
}

/// CMD-063 Item 3：一次性动作不翻 `enabled`，有状态动作照旧按一下切一次。
#[test]
fn one_shot_hotkeys_are_not_toggled() {
    for kind in ["chat", "console", "quit"] {
        assert!(
            is_one_shot_hotkey(&json!({ "type": kind })),
            "{kind} 必须按一次性动作处理"
        );
    }
    for kind in ["expression", "param", "motion", "chain", "through", "toggleThrough"] {
        assert!(
            !is_one_shot_hotkey(&json!({ "type": kind })),
            "{kind} 是有状态开关，仍要翻 enabled"
        );
    }
    // 老配置 / 认不出 `type` 的一律当开关：不能让它们变成按了没反应的死键。
    assert!(!is_one_shot_hotkey(&json!({})));
    assert!(!is_one_shot_hotkey(&Value::Null));
    assert!(!is_one_shot_hotkey(&json!({ "type": 42 })));
}

#[test]
fn normalize_hotkeys_keeps_keyless_entries_and_drops_non_objects() {
    let value = json!([
        { "name": "说话", "keys": "shift+ctrl+numpad1" },
        { "name": "还没录", "keys": "   " },
        { "name": "有开关", "keys": "Ctrl+Alt+F2", "enabled": false,
          "action": { "type": "motion", "index": 2 } },
        "不是对象"
    ]);
    let list = normalize_hotkeys(Some(&value));
    // CMD-055 Item 4：空 `keys` 的条目要**留下**（VTS 导入 / 用户新建都是这种），
    // 只有非对象条目才丢 —— 旧行为把空键位整条删掉，导入看起来「一条都没进来」。
    assert_eq!(list.len(), 3, "只有非对象条目该被丢掉");
    assert_eq!(list[0]["keys"], "Ctrl+Shift+Numpad1");
    // 用户 2026-12-01：缺 `enabled` 一律算关，不能自己就是开的。
    assert_eq!(list[0]["enabled"], Value::Bool(false), "缺省补 false");
    assert_eq!(list[1]["keys"], "", "空键位条目保留，键位为空串");
    assert_eq!(
        list[1]["enabled"],
        Value::Bool(false),
        "没有键位的条目不能默认启用（注册不了）"
    );
    assert_eq!(list[2]["enabled"], Value::Bool(false), "已有值不被覆盖");
    // action 原样保留（界面不能抹掉动作细节）。
    assert_eq!(list[2]["action"]["index"], 2);
}

#[test]
fn broadcast_cursor_is_per_window_and_console_only_is_private() {
    // 用一批不大可能撞上的句柄值：队列是进程级静态，别的用例可能也往里推。
    let display_key = -9_000_001_isize;
    let console_key = -9_000_002_isize;
    drain_broadcast(display_key, false);
    drain_broadcast(console_key, true);

    let shared = json!({ "type": "apply", "marker": "shared" }).to_string();
    let private = json!({ "type": "console-state", "marker": "private" }).to_string();
    push_broadcast(false, serde_json::from_str(&shared).unwrap());
    push_broadcast(true, serde_json::from_str(&private).unwrap());

    let to_display = drain_broadcast(display_key, false);
    assert!(
        to_display.iter().any(|m| m.contains("shared")),
        "显示窗该收到共享消息"
    );
    assert!(
        !to_display.iter().any(|m| m.contains("private")),
        "控制台独享消息不许漏给显示窗"
    );

    let to_console = drain_broadcast(console_key, true);
    assert!(to_console.iter().any(|m| m.contains("shared")));
    assert!(to_console.iter().any(|m| m.contains("private")));

    // 第二次取：游标已经推到末尾，不会重复投递同一条。
    assert!(drain_broadcast(display_key, false).is_empty());
    assert!(drain_broadcast(console_key, true).is_empty());
    forget_broadcast_cursor(display_key);
    forget_broadcast_cursor(console_key);
}

#[test]
fn find_model3_files_recurses_and_ignores_others() {
    let dir = temp_dir("find-model3");
    std::fs::create_dir_all(dir.join("nested/deeper")).unwrap();
    std::fs::write(dir.join("a.model3.json"), "{}").unwrap();
    std::fs::write(dir.join("nested/deeper/b.model3.json"), "{}").unwrap();
    std::fs::write(dir.join("nested/c.motion3.json"), "{}").unwrap();
    std::fs::write(dir.join("d.vtube.json"), "{}").unwrap();

    let found = find_model3_files(&dir.to_string_lossy());
    assert_eq!(found.len(), 2, "只认 *.model3.json，且要递归");
    // 排序结果稳定，`import_model_folder` 才能确定「取第一个」。
    let names: Vec<String> = found
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, vec!["a.model3.json", "b.model3.json"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn find_model3_files_rejects_missing_dir() {
    assert!(find_model3_files("Z:\\definitely\\not\\here").is_empty());
}

#[test]
fn import_model_folder_reports_missing_json_instead_of_panicking() {
    let dir = temp_dir("import-empty");
    std::fs::write(dir.join("readme.txt"), "hi").unwrap();
    let result: Value =
        serde_json::from_str(&import_model_folder(&dir.to_string_lossy())).unwrap();
    assert_eq!(result["ok"], Value::Bool(false));
    assert_eq!(result["count"], 0);
    assert!(result["error"].as_str().unwrap().contains("model3.json"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn import_model_folder_rejects_non_folder() {
    let result: Value = serde_json::from_str(&import_model_folder("Z:\\nope")).unwrap();
    assert_eq!(result["ok"], Value::Bool(false));
    assert!(result["error"].as_str().unwrap().contains("不是一个文件夹"));
}

#[test]
fn read_chains_and_hotkeys_tolerate_missing_files() {
    let dir = temp_dir("sidecar-missing");
    std::fs::create_dir_all(&dir).unwrap();
    // 文件不存在 ⇒ 空表，不报错（控制台显示「还没有…」）。
    assert!(read_chains(&dir).is_empty());
    assert!(read_hotkeys(&dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_chains_returns_steps_and_hotkeys_are_normalized() {
    let dir = temp_dir("sidecar-roundtrip");
    std::fs::create_dir_all(&dir).unwrap();
    let chains = json!({ "chains": [
        { "name": "打招呼", "steps": [
            { "group": "Lunac", "index": 0, "delayMs": 900 },
            { "group": "Lunac", "index": 1, "delayMs": 1400 }
        ] }
    ] });
    write_sidecar(&dir, SIDECAR_CHAINS, &chains.to_string()).unwrap();
    let loaded = read_chains(&dir);
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0]["name"], "打招呼");
    assert_eq!(loaded[0]["steps"].as_array().unwrap().len(), 2);
    // 真的写进了 lunac-live2d/ 而不是模型根。
    assert!(dir.join("lunac-live2d").join(SIDECAR_CHAINS).is_file());

    let hotkeys = json!({ "hotkeys": [
        { "name": "打个招呼", "keys": "ctrl+numpad1" },
        { "name": "空的", "keys": "" }
    ] });
    write_sidecar(&dir, SIDECAR_HOTKEYS, &hotkeys.to_string()).unwrap();
    let loaded = read_hotkeys(&dir);
    // CMD-055 Item 4：空键位的条目也读得回来（列表里可见、可编辑，只是不注册）。
    assert_eq!(loaded.len(), 2, "空 keys 在读侧也要保留");
    assert_eq!(loaded[0]["keys"], "Ctrl+Numpad1", "读出来必须是规范化形状");
    assert_eq!(loaded[1]["keys"], "");
    assert_eq!(
        loaded[1]["enabled"],
        Value::Bool(false),
        "没有键位的条目不能默认启用"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ── CMD-055：全局热键解析 / 线性动作段 / 控制台不变量 ──

/// `parse_hotkey_combo`：能直接喂给 `RegisterHotKey` 的 `(mods, vk)`。
///
/// 修饰键位：Alt=1 / Ctrl=2 / Shift=4 / Win=8，另加 0x4000（`MOD_NOREPEAT`，
/// 抑制长按连发）。主键是 Win32 虚拟键码（字母数字 = ASCII，F1 = 0x70）。
#[test]
fn parse_hotkey_combo_maps_to_win32_modifiers_and_virtual_keys() {
    const NOREPEAT: u32 = 0x4000;
    assert_eq!(parse_hotkey_combo("Ctrl+Alt+1"), Some((NOREPEAT | 0x2 | 0x1, 0x31)));
    assert_eq!(parse_hotkey_combo("Shift+F2"), Some((NOREPEAT | 0x4, 0x71)));
    assert_eq!(parse_hotkey_combo("Ctrl+Shift+A"), Some((NOREPEAT | 0x2 | 0x4, 0x41)));
    // 修饰键顺序 / 大小写都不影响结果。
    assert_eq!(parse_hotkey_combo("alt+CTRL+1"), Some((NOREPEAT | 0x1 | 0x2, 0x31)));
    // Win 键 + 方向键 / 空格 / 小键盘。
    assert_eq!(parse_hotkey_combo("Win+Left"), Some((NOREPEAT | 0x8, 0x25)));
    assert_eq!(parse_hotkey_combo("Ctrl+Space"), Some((NOREPEAT | 0x2, 0x20)));
    assert_eq!(parse_hotkey_combo("Alt+Numpad1"), Some((NOREPEAT | 0x1, 0x61)));
    // 没有修饰键也认（单独一个 F5 / 字母）。
    assert_eq!(parse_hotkey_combo("F12"), Some((NOREPEAT, 0x7B)));
    // 认不出来的一律 None：不注册比注册错一个好。
    assert_eq!(parse_hotkey_combo(""), None);
    assert_eq!(parse_hotkey_combo("   "), None);
    assert_eq!(parse_hotkey_combo("Ctrl"), None, "只有修饰键不是热键");
    assert_eq!(parse_hotkey_combo("Ctrl+"), None);
    assert_eq!(parse_hotkey_combo("Ctrl+NoSuchKey"), None);
    assert_eq!(parse_hotkey_combo("Ctrl+F99"), None, "F 键只到 F24");
}

/// 生成的 `.motion3.json` 必须是**合法**的线性段（CMD-055 Item 4）。
///
/// 段格式：`[段类型, 起点值, 起点时间, 终点时间, 终点值]`，段类型 `0.0` = Linear。
/// 回归：写成 `1.0`（Bezier）后引擎按 5 个控制点解析、整条曲线丢弃 ——
/// 动作「播了但模型不动」。
#[test]
fn generated_motion_uses_linear_segment_marker() {
    let dir = temp_dir("motion-linear");
    let model = dir.join("m.model3.json");
    std::fs::write(&model, "{}").unwrap();
    let model_text = model.to_string_lossy().to_string();
    let built: Value = serde_json::from_str(&motion_create_json(
        &model_text,
        "linear.motion3.json",
        &["ParamAngleX".to_string(), "ParamAngleZ".to_string()],
        2.0,
        20.0,
        false,
    ))
    .unwrap();
    assert_eq!(built["ok"], Value::Bool(true), "生成失败：{built}");
    let path = dir
        .join("lunac-live2d")
        .join("motions")
        .join("linear.motion3.json");
    let text = std::fs::read_to_string(&path).unwrap();
    let motion: Value = serde_json::from_str(&text).unwrap();
    let curves = motion["Curves"].as_array().expect("缺 Curves");
    assert_eq!(curves.len(), 2, "两条曲线都要写出来（Id 不能被跳过）");
    for curve in curves {
        let segments = curve["Segments"].as_array().expect("缺 Segments");
        assert_eq!(segments[0], json!(0.0), "段类型必须是 Linear(0.0)");
        // 线性段 = 段类型 + 两个关键帧的 (时间, 值)。
        assert_eq!(segments.len(), 5, "线性段只能是 5 个数：{segments:?}");
        assert_eq!(segments[3], json!(2.0), "终点时间应等于 Duration");
    }
    // Meta 的计数要和实际曲线条数一致（引擎按它预分配）。
    assert_eq!(motion["Meta"]["CurveCount"], json!(2));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `ids` 为空时也要产生曲线（否则新建出来的动作是个空壳）。
#[test]
fn generated_motion_falls_back_to_reference_parameters() {
    let dir = temp_dir("motion-fallback-ids");
    let model = dir.join("m.model3.json");
    std::fs::write(&model, "{}").unwrap();
    let model_text = model.to_string_lossy().to_string();
    let built: Value = serde_json::from_str(&motion_create_json(
        &model_text,
        "fallback.motion3.json",
        &[],
        1.0,
        10.0,
        false,
    ))
    .unwrap();
    assert_eq!(built["ok"], Value::Bool(true), "生成失败：{built}");
    let text = std::fs::read_to_string(
        dir.join("lunac-live2d")
            .join("motions")
            .join("fallback.motion3.json"),
    )
    .unwrap();
    let motion: Value = serde_json::from_str(&text).unwrap();
    let curves = motion["Curves"].as_array().expect("缺 Curves");
    assert!(!curves.is_empty(), "空 ids 必须回落到参考参数");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 控制台页面的结构不变量（CMD-055 Item 1 / 2 / 3）。
///
/// 这些是**用户能直接看到**的那几个改动点，写成断言免得后续改动悄悄退回去。
#[test]
fn host_html_console_invariants_for_cmd_055() {
    let html = HOST_HTML;

    // Item 1：关闭按钮里是内联 SVG，不再是「关闭」两个字。
    let close_at = html.find("id=\"consClose\"").expect("缺 #consClose");
    let close_tag = &html[close_at.saturating_sub(120)..(close_at + 320).min(html.len())];
    assert!(
        close_tag.contains("<svg") && close_tag.contains("M3 3 L11 11"),
        "关闭按钮里必须是内联 SVG 叉号"
    );
    assert!(
        !close_tag.contains(">关闭<"),
        "关闭按钮里不该再有「关闭」文字"
    );
    // 「浏览」并进「导入」：只剩一个导入按钮。
    assert!(html.contains("id=\"btnImport\""));
    assert!(!html.contains("btnPickFolder"), "浏览按钮应已合并进导入");

    // Item 2：数字框隐藏原生上下箭头；四个变换控件不再挂读数 span。
    assert!(html.contains("::-webkit-inner-spin-button"));
    assert!(html.contains("::-webkit-outer-spin-button"));
    for gone in [
        "id=\"rgScaleVal\"",
        "id=\"rgRotationVal\"",
        "id=\"rgOffsetXVal\"",
        "id=\"rgOffsetYVal\"",
    ] {
        assert!(!html.contains(gone), "{gone} 应已删除（数字框就是读数）");
    }
    // 四个控件每个都是「滑条 + 数字框」一套。
    for id in ["inScale", "inRotation", "inOffsetX", "inOffsetY"] {
        assert!(
            html.contains(&format!("id=\"{id}\"")),
            "缺数字输入框 #{id}"
        );
    }

    // Item 1：置顶 / 穿透 / 重置按钮都从控制台撤掉了（改由菜单与热键负责）。
    for gone in [
        "id=\"ckTopmost\"",
        "id=\"ckThrough\"",
        "id=\"btnResetShape\"",
        "id=\"btnResetPos\"",
    ] {
        assert!(!html.contains(gone), "{gone} 应已从控制台移除");
    }

    // Item 3：调试页只剩参数表，旧卡片（模型信息 / 表情 / 置顶列表）全部消失。
    let page_at = html.find("data-page=\"debug\"").expect("缺调试页");
    let page_end = html[page_at..]
        .find("data-page=\"hotkey\"")
        .map(|offset| page_at + offset)
        .unwrap_or(html.len());
    let page = &html[page_at..page_end];
    for gone in [
        "id=\"modelInfo\"",
        "id=\"exprWrap\"",
        "id=\"paramList\"",
        "id=\"btnPinParam\"",
        "id=\"selParam\"",
        "id=\"inParamValue\"",
    ] {
        assert!(!page.contains(gone), "调试页不该再有 {gone}");
    }
    assert!(page.contains("id=\"paramWrap\""), "调试页必须保留参数滑条容器");

    // Item 3.1 / 3.2 / 3.3：滑条填充、参数缓存、绝对定位叠放页签。
    assert!(html.contains("syncRangeFill"), "缺 syncRangeFill");
    assert!(html.contains("CONS.liveParams"), "缺 CONS.liveParams 缓存");
    assert!(html.contains("position:absolute;inset:0"), "缺绝对定位叠放页");
    assert!(html.contains("visibility:hidden"));
    assert!(
        html.contains("requestAnimationFrame(resyncDebugRanges)"),
        "切回调试页必须在下一帧重刷滑条"
    );
}

/// CMD-061：参数别名表 / 动作参数链的读—写—回读（两个旁挂文件各一份）。
///
/// 断言对象是**文件内容**：回读同一个 `read_*` 只证明函数自洽，写到别的路径上
/// 一样能过 —— 所以三种情况都查一遍：空文件 → 写入 → 落盘 → 回读。
#[test]
fn param_aliases_and_motion_chains_round_trip() {
    let dir = temp_dir("cmd061-sidecars");

    // 空目录：两张表都是空对象，且都不是错误。
    assert_eq!(read_param_aliases(&dir)["aliases"], json!({}));
    assert_eq!(read_motion_chains(&dir)["motions"], json!({}));

    // 别名：写两个、丢掉空条目、落盘到 lunac-live2d/ 下、回读一致。
    let aliases = json!({
        "aliases": {
            "ParamEyeLOpen": { "alias": "左眼睁开", "description": "0=闭眼，1=完全睁开" },
            "ParamAngleX": { "alias": "头左右" },
            "ParamEmpty": { "alias": "   ", "description": "" },
        }
    });
    write_param_aliases(&dir, &aliases).expect("写别名表");
    let path = dir.join(PET_SIDE_DIR).join(SIDECAR_PARAM_ALIASES);
    assert!(path.is_file(), "别名表必须落在 lunac-live2d/ 下");
    let on_disk: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(on_disk["aliases"]["ParamEyeLOpen"]["alias"], json!("左眼睁开"));
    assert_eq!(
        on_disk["aliases"]["ParamEyeLOpen"]["description"],
        json!("0=闭眼，1=完全睁开")
    );
    assert!(
        on_disk["aliases"].get("ParamEmpty").is_none(),
        "空别名 + 空说明的条目要丢掉"
    );
    assert!(on_disk["updatedAt"].as_u64().unwrap_or(0) > 0, "要写 updatedAt");
    let read_back = read_param_aliases(&dir);
    assert_eq!(read_back["aliases"]["ParamAngleX"]["alias"], json!("头左右"));

    // 动作参数链：按动作名索引，step 深结构原样保存。
    let chains = json!({
        "motions": {
            "nod": {
                "loop": true,
                "steps": [
                    {
                        "kind": "param", "paramId": "ParamAngleX", "targetValue": 30.0,
                        "durationMs": 400, "delayMs": 120, "easing": "smooth",
                        "resetAfter": true
                    },
                    {
                        "kind": "expression", "name": "smile", "enabled": true,
                        "durationMs": 0, "delayMs": 0
                    }
                ]
            },
            "wave": { "loop": false, "steps": [] }
        }
    });
    write_motion_chains(&dir, &chains).expect("写动作参数链");
    let path = dir.join(PET_SIDE_DIR).join(SIDECAR_MOTION_CHAINS);
    assert!(path.is_file(), "参数链必须落在 lunac-live2d/ 下");
    let read_back = read_motion_chains(&dir);
    assert_eq!(read_back["motions"]["nod"]["loop"], json!(true));
    assert_eq!(read_back["motions"]["nod"]["steps"][0]["easing"], json!("smooth"));
    assert_eq!(read_back["motions"]["nod"]["steps"][0]["resetAfter"], json!(true));
    assert_eq!(read_back["motions"]["nod"]["steps"][1]["kind"], json!("expression"));
    assert_eq!(read_back["motions"]["wave"]["steps"], json!([]));

    // 旧 sidecar 被写坏：不许 panic，也不许影响已经落盘的单文件
    // （修复 4 之后 `lunac.pet.json` 的 `motionChains` 才是权威读源）。
    std::fs::write(dir.join(PET_SIDE_DIR).join(SIDECAR_MOTION_CHAINS), "{{{").unwrap();
    assert_eq!(
        read_motion_chains(&dir)["motions"]["nod"]["loop"],
        json!(true),
        "单文件里的参数链不受旧 sidecar 损坏影响"
    );
    // 全新目录里只有一份坏 sidecar ⇒ 空表（不报错、不 panic）。
    let fresh = temp_dir("cmd061-motion-chains-corrupt");
    std::fs::create_dir_all(fresh.join(PET_SIDE_DIR)).unwrap();
    std::fs::write(fresh.join(PET_SIDE_DIR).join(SIDECAR_MOTION_CHAINS), "{{{").unwrap();
    assert_eq!(read_motion_chains(&fresh)["motions"], json!({}));
    let _ = std::fs::remove_dir_all(&fresh);
    let _ = std::fs::remove_dir_all(&dir);
}

/// CMD-061 Item 1 / 2 / 3 / 4：动作页与控制台的结构不变量。
///
/// 删掉的那些控件是**必须消失**的（否则「工具栏瘦身」等于没做），
/// 四个弹层与两条 save 消息是**必须存在**的（否则页面点了没反应）。
#[test]
fn host_html_cmd_061_invariants() {
    let html = HOST_HTML;
    for gone in [
        "id=\"btnResetMotions\"",
        "id=\"ckMotionPhysics\"",
        "id=\"btnPlayMotion\"",
        "id=\"btnStopMotion\"",
        "id=\"btnRenameMotion\"",
        "id=\"btnDeleteMotion\"",
        "id=\"ckLoopMotion\"",
    ] {
        assert!(!html.contains(gone), "{gone} 必须从动作页删掉（CMD-061 Item 1/2）");
    }
    for kept in [
        "id=\"motionCreateModal\"",
        "id=\"motionEditModal\"",
        "id=\"chainEditModal\"",
        "id=\"paramAliasModal\"",
        "id=\"btnOpenMotionCreate\"",
        "id=\"btnOpenChainCreate\"",
        "id=\"motionStepList\"",
        "id=\"chainSteps\"",
        "id=\"inAliasName\"",
        "id=\"inAliasDesc\"",
    ] {
        assert!(html.contains(kept), "缺 {kept}（CMD-061）");
    }
    // 两条新的控制台消息 + 显示窗的链播放。
    for needle in [
        "param-aliases-save",
        "motion-chains-save",
        "function playMotionChain",
        "function playMotionEntry",
        "function motionChainOf",
        "function openMotionEdit",
        "function openChainEdit",
        "function openParamAlias",
        "requestAnimationFrame(frame)",
    ] {
        assert!(html.contains(needle), "缺 {needle}");
    }
    // 物理参数不再由页面决定（pet.rs 侧缺省就是 true）。
    assert!(
        html.contains("includePhysics: true"),
        "新建动作必须恒定带上物理参数"
    );
}

/// CMD-055 Item 4：显示窗专有的消息监听必须被 `IS_CONSOLE` 挡住，
/// 「停止动作」不许再摸不存在的 `motionManager`。
#[test]
fn host_html_display_only_paths_are_gated() {
    let html = HOST_HTML;
    let listener = html
        .find("window.chrome.webview.addEventListener('message'")
        .expect("缺消息监听器");
    // host.html 是中文文案：固定字节窗口会切在多字节字符中间 panic，
    // 所以从窗口末端往前退到最近的字符边界再切。
    let head_end = (listener..(listener + 400).min(html.len()))
        .rev()
        .find(|i| html.is_char_boundary(*i))
        .unwrap_or(listener);
    let head = &html[listener..head_end];
    assert!(
        head.contains("if (IS_CONSOLE) return;"),
        "显示窗监听器开头必须有 IS_CONSOLE 闸"
    );
    assert!(
        !html.contains("handle.motionManager)") && !html.contains("handle.motionManager."),
        "引擎没有导出 motionManager，停动作必须走 stopChain"
    );
    assert!(html.contains("stopChain"), "缺 stopChain 调用");
    assert!(html.contains("playChain"), "缺 playChain 调用");
    assert!(
        html.contains("onMotionProgress"),
        "mountLive2D 要接上动作进度回执"
    );
    assert!(
        html.contains("reloadPending"),
        "动作清单变化后要能强制重挂模型"
    );
}

#[test]
fn read_chains_ignores_corrupt_json() {
    let dir = temp_dir("sidecar-corrupt");
    std::fs::create_dir_all(dir.join("lunac-live2d")).unwrap();
    std::fs::write(dir.join("lunac-live2d").join(SIDECAR_CHAINS), "{{{").unwrap();
    assert!(read_chains(&dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

// ── 修复 4：热键 / 动作链统一读写单文件 `<模型目录>/lunac.pet.json` ──────────

/// 打开一个**已有**模型目录（带 `*.vtube.json` + 旧 sidecar、还没有 `lunac.pet.json`）：
/// 只调读入口就该自动扫描、合并并落盘 `lunac.pet.json` —— 不需要重新走一遍导入流程。
#[test]
fn reads_auto_migrate_legacy_sidecars_into_model_pet_file() {
    let dir = temp_dir("model-pet-migrate");
    std::fs::create_dir_all(dir.join(PET_SIDE_DIR)).unwrap();
    // VTS 热键表（PascalCase 导出）
    std::fs::write(
        dir.join("keys.vtube.json"),
        json!({ "Hotkeys": [ {
            "Name": "挥手",
            "Action": "TriggerAnimation",
            "File": "motions/挥手.motion3.json",
            "Triggers": { "Trigger1": "LeftControl", "Trigger2": "Key1" }
        } ] })
        .to_string(),
    )
    .unwrap();
    // 旧动作链
    write_sidecar(
        &dir,
        SIDECAR_CHAINS,
        &json!({ "chains": [ { "name": "打招呼", "steps": [] } ] }).to_string(),
    )
    .unwrap();
    // 旧动作参数链
    std::fs::write(
        dir.join(PET_SIDE_DIR).join(SIDECAR_MOTION_CHAINS),
        json!({ "motions": { "nod": { "loop": true, "steps": [] } }, "updatedAt": 7 })
            .to_string(),
    )
    .unwrap();
    assert!(
        !dir.join(MODEL_PET_FILE).is_file(),
        "起点没有 lunac.pet.json（模拟打开一个老模型目录）"
    );

    let chains = read_chains(&dir);
    assert_eq!(chains.len(), 1, "旧 lunac.chains.json 要自动并进来");
    assert_eq!(chains[0]["name"], json!("打招呼"));
    let motion = read_motion_chains(&dir);
    assert_eq!(motion["motions"]["nod"]["loop"], json!(true));
    let hotkeys = read_hotkeys(&dir);
    assert_eq!(hotkeys.len(), 1, "*.vtube.json 的热键要自动并进来：{hotkeys:?}");
    assert_eq!(hotkeys[0]["keys"], json!("Ctrl+1"));

    // 三段都真的落进了单文件。
    let path = dir.join(MODEL_PET_FILE);
    assert!(path.is_file(), "读入口必须自动生成 lunac.pet.json");
    let pet: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(pet["hotkeys"][0]["keys"], json!("Ctrl+1"));
    assert_eq!(pet["chains"][0]["name"], json!("打招呼"));
    assert_eq!(pet["motionChains"]["motions"]["nod"]["loop"], json!(true));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 旧 `lunac.ui.json` 的 `idleMotions` 也要并进单文件；`read_side_json` 必须直读
/// `lunac.pet.json`（旧热键侧车停在空表时也不许把热键读丢）。
#[test]
fn idle_motions_migrate_and_read_side_json_prefers_model_pet_file() {
    let dir = temp_dir("model-pet-idle");
    std::fs::create_dir_all(dir.join(PET_SIDE_DIR)).unwrap();
    let model = dir.join("m.model3.json");
    std::fs::write(&model, r#"{"Version":3,"FileReferences":{}}"#).unwrap();
    write_sidecar(
        &dir,
        SIDECAR_UI,
        &json!({ "idleMotions": ["wave", "idle"] }).to_string(),
    )
    .unwrap();
    write_sidecar(&dir, SIDECAR_HOTKEYS, r#"{"hotkeys":[]}"#).unwrap();
    write_model_pet(
        &dir,
        &json!({ "hotkeys": [
            { "id": "hk-1", "keys": "Ctrl+Alt+1", "actionType": "motion", "name": "wave", "enabled": true },
            { "id": "hk-2", "keys": "Ctrl+Alt+2", "actionType": "chat", "name": "", "enabled": false }
        ] }),
    )
    .unwrap();

    assert_eq!(
        idle_motions(&model.to_string_lossy()),
        vec!["wave".to_string(), "idle".to_string()]
    );
    let pet = read_model_pet(&dir);
    assert_eq!(
        pet["idleMotions"],
        json!(["wave", "idle"]),
        "旧 lunac.ui.json 的 idleMotions 要并进单文件：{pet}"
    );

    let raw = read_side_json(&model.to_string_lossy(), "hotkeys");
    let value: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(value["ok"], json!(true), "{value}");
    let text: Value = serde_json::from_str(value["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        text["hotkeys"].as_array().map(Vec::len),
        Some(2),
        "read_side_json 必须读 lunac.pet.json，不许读空的旧侧车：{value}"
    );
    assert_eq!(text["hotkeys"][0]["keys"], json!("Ctrl+Alt+1"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 写热键 / 动作链 / 动作参数链都必须同步落盘 `lunac.pet.json`；
/// 清空成 `[]` 之后，就算旧 sidecar 被写回旧内容也**绝不复活**。
#[test]
fn writes_land_in_model_pet_file_and_clearing_never_resurrects_sidecars() {
    let dir = temp_dir("model-pet-writes");
    std::fs::create_dir_all(dir.join(PET_SIDE_DIR)).unwrap();
    std::fs::write(
        dir.join("keys.vtube.json"),
        json!({ "Hotkeys": [ {
            "Name": "挥手",
            "Action": "TriggerAnimation",
            "File": "motions/a.motion3.json",
            "Triggers": { "Trigger1": "LeftControl", "Trigger2": "Key1" }
        } ] })
        .to_string(),
    )
    .unwrap();

    // ① 写热键（public 入口：vtube 导入）⇒ `hotkeys` 必须进 lunac.pet.json。
    assert_eq!(import_hotkeys_from_folder(&dir), 1);
    let pet = read_model_pet(&dir);
    assert_eq!(
        pet["hotkeys"][0]["keys"],
        json!("Ctrl+1"),
        "热键必须落进 lunac.pet.json：{pet}"
    );
    // 整表开关也要落盘（它是最常走的写入口）。
    assert!(set_all_hotkeys_enabled(&dir, true).is_ok());
    let pet = read_model_pet(&dir);
    assert_eq!(pet["hotkeys"][0]["enabled"], json!(true), "开关要进单文件");

    // ② 动作链 / 动作参数链
    write_chains(&dir, &[json!({ "name": "新链", "steps": [] })]).unwrap();
    write_motion_chains(
        &dir,
        &json!({ "motions": { "nod": { "loop": true, "steps": [] } } }),
    )
    .unwrap();
    let pet = read_model_pet(&dir);
    assert_eq!(pet["chains"][0]["name"], json!("新链"), "动作链要进单文件：{pet}");
    assert_eq!(
        pet["motionChains"]["motions"]["nod"]["loop"],
        json!(true),
        "动作参数链要进单文件：{pet}"
    );
    assert_eq!(read_chains(&dir)[0]["name"], json!("新链"));
    assert_eq!(read_motion_chains(&dir)["motions"]["nod"]["loop"], json!(true));

    // ③ 全部清空成 `[]` / `{}`
    std::fs::remove_file(dir.join("keys.vtube.json")).unwrap();
    assert_eq!(import_hotkeys_from_folder(&dir), 0);
    write_chains(&dir, &[]).unwrap();
    write_motion_chains(&dir, &json!({ "motions": {} })).unwrap();

    // 旧 sidecar 再被外部工具写回旧内容：pet.json 里已经有这一键 ⇒ 一律不复活。
    write_sidecar(
        &dir,
        SIDECAR_CHAINS,
        &json!({ "chains": [ { "name": "外部写回的旧链", "steps": [] } ] }).to_string(),
    )
    .unwrap();
    write_sidecar(
        &dir,
        SIDECAR_HOTKEYS,
        &json!({ "hotkeys": [ { "id": "zombie", "name": "僵尸热键", "keys": "Ctrl+F9" } ] })
            .to_string(),
    )
    .unwrap();
    std::fs::write(
        dir.join(PET_SIDE_DIR).join(SIDECAR_MOTION_CHAINS),
        json!({ "motions": { "zombie": { "loop": true, "steps": [] } }, "updatedAt": 9 })
            .to_string(),
    )
    .unwrap();

    assert!(read_chains(&dir).is_empty(), "清空成 [] 不许复活 lunac.chains.json");
    assert!(read_hotkeys(&dir).is_empty(), "清空成 [] 不许复活 lunac.hotkeys.json");
    assert_eq!(
        read_motion_chains(&dir)["motions"],
        json!({}),
        "清空成 {{}} 不许复活 lunac.motion-chains.json"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn console_page_url_carries_console_mode() {
    // 控制台复用同一个页面，靠 query 分流 —— 地址变了页面就起不来面板。
    assert!(CONSOLE_PAGE_URL.starts_with(HOST_PAGE_URL));
    assert!(CONSOLE_PAGE_URL.contains("mode=console"));
    // 宿主 `serve()` 只按路径匹配，query 必须被剥掉，否则 host.html 404。
    let path = CONSOLE_PAGE_URL
        .strip_prefix(HOST_ORIGIN)
        .unwrap()
        .split(['?', '#'])
        .next()
        .unwrap();
    assert_eq!(path, "/host.html");
}

#[test]
fn host_html_contains_console_pieces() {
    // 页面是编译期常量，这几块缺任何一个控制台都会残废：面板容器、模式分流、
    // 自定义下拉、滑动开关、气泡四件套、动作链播放器。
    for needle in [
        "id=\"console\"",
        "mode=console",
        "pet-select",
        "settings-toggle",
        "say-delta",
        "say-error",
        "playChain",
        "keysFromEvent",
        "console-ready",
        "import-model-dir",
        "hotkeys-save",
        "chains-play",
    ] {
        assert!(HOST_HTML.contains(needle), "HOST_HTML 缺了 {needle}");
    }
    // 原生控件与 emoji 都不许出现（页面统一自绘）。
    assert!(!HOST_HTML.contains("<select"), "不许用原生 select");
}

/// CMD-060 Item 2 / 5：热键页只留一个「新增热键」入口 + 弹层，三个旧按钮全删。
#[test]
fn host_html_hotkey_page_drops_legacy_buttons() {
    assert!(
        HOST_HTML.contains("id=\"btnOpenHotkeyModal\""),
        "热键页要留「新增热键」入口"
    );
    assert!(HOST_HTML.contains("id=\"hotkeyModal\""), "新增热键要走独立弹层");
    assert!(HOST_HTML.contains("id=\"btnHotkeyModalAdd\""));
    for gone in [
        "id=\"btnImportVtube\"",
        "id=\"btnTestHotkey\"",
        "id=\"btnResetHotkeys\"",
        // 「保存」也删掉了：录到 / 改完即时落盘。
        "id=\"btnSaveHotkeys\"",
    ] {
        assert!(!HOST_HTML.contains(gone), "{gone} 应当已经删掉");
    }
}

/// CMD-060 Item 3 / 4：开关挡冒泡、下拉菜单用 fixed 定位摆位。
#[test]
fn host_html_toggle_and_dropdown_are_fixed() {
    // 开关的 label / input 都 stopPropagation，否则 row 的 click 会把列表重铺。
    assert!(HOST_HTML.contains("toggle.addEventListener('click'"));
    assert!(HOST_HTML.contains("cb.addEventListener('click'"));
    // 菜单靠 placePetSelect 按 rect 摆，CSS 里 expand 时改成 position:fixed。
    assert!(HOST_HTML.contains("function placePetSelect"));
    assert!(HOST_HTML.contains("placePetSelect(sel)"));
    assert!(HOST_HTML.contains("placePetSelect(kind)"));
    assert!(HOST_HTML.contains(".pet-select.open .pet-select-menu{position:fixed"));
}

/// CMD-060 Item 7：语音页要有一键下载 + 取消 + 手动入口，并且接的是
/// `voice-download*` 三条消息。
#[test]
fn host_html_voice_page_has_download_controls() {
    for needle in [
        "id=\"btnVoiceDownload\"",
        "id=\"btnVoiceDownloadCancel\"",
        "id=\"btnVoiceGithub\"",
        "id=\"btnVoiceHf\"",
        "id=\"voiceModelState\"",
        "voice-download-progress",
        "voice-download-done",
        "voice-download-cancel",
        "voice-open-url",
    ] {
        assert!(HOST_HTML.contains(needle), "HOST_HTML 缺了 {needle}");
    }
}

#[test]
fn dir_listing_exposes_folders_models_and_quick_access() {
    // 应用内选择器靠这个 JSON 渲染中栏：子目录、模型标记、模型文件名都要在，
    // 顺序按名字小写排（和页面里的展示一致）。
    let root = temp_dir("picker-list");
    std::fs::create_dir_all(root.join("b-model")).unwrap();
    std::fs::create_dir_all(root.join("A-plain")).unwrap();
    std::fs::write(root.join("b-model").join("Cat.model3.json"), "{}").unwrap();
    std::fs::write(root.join("b-model").join("tex.png"), "x").unwrap();
    std::fs::write(root.join("Top.model3.json"), "{}").unwrap();
    std::fs::write(root.join("readme.txt"), "x").unwrap();

    let value: Value =
        serde_json::from_str(&list_dir_json(&root.to_string_lossy())).unwrap();
    assert_eq!(value["type"], "dir-list");
    assert_eq!(value["ok"], true);
    assert_eq!(
        value["path"].as_str().unwrap().to_lowercase(),
        root.to_string_lossy().to_lowercase()
    );
    let names: Vec<&str> = value["dirs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["A-plain", "b-model"], "子目录按名字排序，只列目录");
    let model_dir = value["dirs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == "b-model")
        .unwrap();
    assert_eq!(model_dir["hasModel"], true);
    assert_eq!(model_dir["itemCount"], 2);
    let plain_dir = value["dirs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == "A-plain")
        .unwrap();
    assert_eq!(plain_dir["hasModel"], false);
    // 当前目录自己的 *.model3.json 单列出来，txt 不算。
    assert_eq!(value["models"], json!(["Top.model3.json"]));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn host_html_has_in_app_picker_and_no_native_dir_dialog() {
    // 应用内选择器的骨架必须在页面里：容器、入口、列表/预览/确认、目录消息。
    for needle in [
        "id=\"picker\"",
        "id=\"pkSide\"",
        "id=\"pkList\"",
        "id=\"pkPreview\"",
        "id=\"pkPath\"",
        "id=\"pkSearch\"",
        // CMD-055 Item 1：「浏览」并进「导入」了，入口只剩一个 btnImport。
        "btnImport",
        "pkOpen(",
        "选择此文件夹",
        "'list-dir'",
        "dir-list",
    ] {
        assert!(HOST_HTML.contains(needle), "HOST_HTML 缺了 {needle}");
    }
    // 原生系统选目录框已经废弃：`list-dir` 只走 list_dir_json。
    let source = concat!(include_str!("mod.rs"), include_str!("config.rs"), include_str!("models.rs"), include_str!("bridge.rs"), include_str!("console.rs"), include_str!("hotkeys.rs"), include_str!("import.rs"), include_str!("persona.rs"), include_str!("proactive.rs"), include_str!("screen.rs"), include_str!("sidecar.rs"), include_str!("windows_host/mod.rs"), include_str!("windows_host/window.rs"), include_str!("windows_host/webview.rs"), include_str!("windows_host/display.rs"), include_str!("windows_host/menu.rs"), include_str!("windows_host/messages.rs"));
    assert!(
        !source.contains("pick_dir_with_title(\"选择桌宠模型文件夹\")"),
        "pet.rs 还在弹原生选目录框"
    );
    assert!(!HOST_HTML.contains("<select"), "不许用原生 select");
}

#[test]
fn list_dir_json_reports_bad_path_without_panicking() {
    // 不存在的路径：不能 panic，要么回落到可用目录（ok:true），要么如实报错。
    let missing = std::env::temp_dir().join(format!(
        "lunac-pet-picker-missing-{}",
        std::process::id()
    ));
    let value: Value =
        serde_json::from_str(&list_dir_json(&missing.to_string_lossy())).unwrap();
    assert_eq!(value["type"], "dir-list");
    assert!(value["dirs"].is_array());
    assert!(value["quick"].is_array());
    assert!(value["drives"].is_array());
    if value["ok"] == Value::Bool(true) {
        // 回落到主目录 / 模型目录时，path 必须是真实存在的目录。
        let path = value["path"].as_str().unwrap();
        assert!(std::path::Path::new(path).is_dir(), "回落目录必须真实存在");
    } else {
        assert!(!value["error"].as_str().unwrap_or_default().is_empty());
    }
    // 空路径同样不许 panic。
    let empty: Value = serde_json::from_str(&list_dir_json("")).unwrap();
    assert_eq!(empty["type"], "dir-list");
}

#[test]
fn hex_roundtrip_handles_chinese_paths() {
    let path = "C:\\用户\\模型\\x.model3.json";
    let hex = hex_encode(path.as_bytes());
    assert_eq!(decode_fs_path(&hex).unwrap(), std::path::PathBuf::from(path));
    assert!(hex_decode("abc").is_none());
    assert!(hex_decode("zz").is_none());
}

#[test]
fn allowed_paths_are_limited_to_the_current_shape() {
    let cfg = parse_config(r#"{"model":"C:/models/cat/x.model3.json"}"#);
    assert!(path_allowed(&cfg, std::path::Path::new("C:/models/cat/x.model3.json")));
    assert!(path_allowed(&cfg, std::path::Path::new("C:/models/cat/textures/t0.png")));
    assert!(!path_allowed(&cfg, std::path::Path::new("C:/models/other/t0.png")));
    assert!(!path_allowed(&cfg, std::path::Path::new("C:/Windows/win.ini")));

    let image = parse_config(r#"{"image":"C:/pics/pet.gif"}"#);
    assert!(path_allowed(&image, std::path::Path::new("C:/pics/pet.gif")));
    assert!(!path_allowed(&image, std::path::Path::new("C:/pics/other.gif")));
}

/// CMD-023（P0-1）：`/fs/` 只认「词法上在形象目录内 + 不含 `..`」的路径。
#[test]
fn fs_paths_with_parent_dir_are_rejected() {
    let cfg = parse_config(r#"{"model":"C:\\models\\cat\\x.model3.json"}"#);
    // 词法上「看着在 models\cat 里」，实际指到 config\ai.json。
    let evil = std::path::Path::new("C:\\models\\cat\\..\\..\\..\\config\\ai.json");
    assert!(has_parent_dir(evil));
    assert!(
        !path_allowed(&cfg, evil),
        "含 .. 的路径必须被拒（哪怕词法前缀在模型目录内）"
    );
    // 相反方向同样要杀掉：先出去再回来。
    assert!(!path_allowed(
        &cfg,
        std::path::Path::new("C:\\models\\cat\\..\\cat\\x.model3.json")
    ));
    // 图片模式同理。
    let image = parse_config(r#"{"image":"C:\\pics\\pet.gif"}"#);
    assert!(!path_allowed(
        &image,
        std::path::Path::new("C:\\pics\\..\\config\\ai.json")
    ));
    // 正常路径不受影响。
    assert!(path_allowed(&cfg, std::path::Path::new("C:\\models\\cat\\textures\\t0.png")));
}

/// `/fs/<hex>` 的十六进制解码层同样拦 `..`：解出来是 URL 输入，不是用户手选路径。
#[test]
fn decode_fs_path_rejects_parent_dir() {
    let evil = hex_encode(b"C:\\models\\cat\\..\\..\\..\\config\\ai.json");
    assert!(decode_fs_path(&evil).is_none(), "解码层就要拒掉 ..");
    let ok = hex_encode(b"C:\\models\\cat\\x.model3.json");
    assert_eq!(
        decode_fs_path(&ok).unwrap(),
        std::path::PathBuf::from("C:\\models\\cat\\x.model3.json")
    );
}

/// CMD-062 Item 4：右键菜单搬到宿主侧的 Win32 原生弹出菜单。
#[test]
fn host_html_context_menu_is_native() {
    // 页面只负责「用户按了右键」这一个事实：菜单本体在 pet.rs 里用
    // `TrackPopupMenuEx` 画，落在窗口坐标系里，贴边也不会被桌宠窗裁掉。
    assert!(
        HOST_HTML.contains("post({ type: 'context-menu' })"),
        "右键必须发 context-menu 给宿主"
    );
    assert!(
        !HOST_HTML.contains("id=\"menu\""),
        "页面内自绘菜单必须下线（会被窗口边界裁掉）"
    );
    for gone in [
        "data-act=\"console\"",
        "data-act=\"model-menu\"",
        "data-act=\"topmost\"",
        "data-act=\"through\"",
        "data-act=\"reset-shape\"",
        "data-act=\"reset-pos\"",
        "data-act=\"proactive\"",
        "data-act=\"reload-model\"",
        "data-act=\"change-model\"",
        "data-act=\"quit\"",
    ] {
        assert!(!HOST_HTML.contains(gone), "HTML 菜单项必须删掉：{gone}");
    }
    // ZipVoice 已经整条下线（pet_voice 只认 gpt_sovits）：页面上不许再出现。
    assert!(!HOST_HTML.contains("zipvoice"), "ZipVoice 残留必须清掉");
    assert!(!HOST_HTML.contains("ZipVoice"), "ZipVoice 残留必须清掉");
}

/// CMD-062 Item 1：主动页只剩一个开关，旧的「定时器 / 配额 / 抓屏」控件必须全下线。
#[test]
fn host_html_proactive_page_is_event_driven() {
    // 唯一控件：一个自动保存的开关。
    assert!(HOST_HTML.contains("id=\"ckProactive\""), "缺了主动反应开关");
    assert!(
        HOST_HTML.contains("type: 'proactive-set', patch: { enabled: $('ckProactive').checked }"),
        "开关必须在 change 时自动保存"
    );
    // 旧控件全部下线：留着就是「改了也不生效」的死界面。
    for gone in [
        "id=\"inInterval\"",
        "id=\"inDailyCap\"",
        "id=\"inPoll\"",
        "id=\"inGap\"",
        "id=\"inDiff\"",
        "id=\"ckScreenWatch\"",
        "id=\"btnSaveProactive\"",
        "id=\"btnLookScreen\"",
        "id=\"proactiveQuota\"",
    ] {
        assert!(!HOST_HTML.contains(gone), "旧主动页控件必须删掉：{gone}");
    }
    // `#ckProactive` 只许出现在主动页那一处（重复 id 会让回填写到错的那个）。
    assert_eq!(
        HOST_HTML.matches("id=\"ckProactive\"").count(),
        1,
        "#ckProactive 只能有一个"
    );
}

/// CMD-062 Item 3 / 5：热键开关、表情分层、鼠标侧键这些契约要在页面里。
#[test]
fn host_html_cmd_062_invariants() {
    // 热键开关要真的通知宿主（只存盘不改效果 = 点了没反应）。
    // 用户 2026-12-01：开关发的是**单条补丁**（整表覆盖会互相抹掉），
    // 效果仍由宿主回投的 `hotkey-toggle` 落地。
    assert!(HOST_HTML.contains("type: 'hotkeys-set-enabled'"));
    assert!(
        HOST_HTML.contains("m.type === 'hotkey-toggle'"),
        "显示窗还要认这条"
    );
    // 开关默认关：缺 `enabled` 不能显示成开。
    assert!(HOST_HTML.contains("cb.checked = hk.enabled === true"));
    assert!(HOST_HTML.contains("idleMotions: c.idleMotions || []"));
    // 独立 `*.exp3.json` 要传进引擎，否则表情列表点一半是空的。
    assert!(HOST_HTML.contains("extraExpressions: c.extraExpressions || []"));
    // `motion` / `chain` 的「关」必须停链，而不是调引擎里根本不存在的接口。
    assert!(
        !HOST_HTML.contains("handle.stopAllMotions"),
        "引擎没有该接口，调用会被 try 吃掉 = 停止没反应"
    );
    assert!(HOST_HTML.contains("handle.stopChain()"));
    // 选择器：刷新是 SVG 图标、没有「上一级」按钮、鼠标侧键要走后退 / 前进。
    assert!(HOST_HTML.contains("id=\"pkRefresh\""));
    assert!(!HOST_HTML.contains("id=\"pkUp\""), "#pkUp 必须删掉");
    assert!(HOST_HTML.contains("ev.button !== 3 && ev.button !== 4"));
    assert!(HOST_HTML.contains("ev.key === 'F5'"));
    // 两条 `applyModel` 的 catch 都要带过期守卫，否则旧失败会藏掉新模型。
    assert!(
        HOST_HTML.matches("if (token !== applySeq) return;").count() >= 3,
        "applyModel 的 catch 要带过期守卫"
    );
}

/// 用户 2026-12-03：「进入时之前开着的状态」要真的生效。
///
/// 盘上 `enabled: true` 的条目只解决「开关显示成开」，效果还得显示窗在模型
/// 挂上之后自己套回去（宿主没有引擎）。三处契约缺一不可：
/// ① `apply.config` 带 `hotkeys` 进 `CONS`；② 模型挂载收尾调 `resumeEnabledHotkeys`；
/// ③ 恢复只认显式 `enabled === true`，且只补有持久残留的表情 / 参数。
#[test]
fn host_html_resumes_enabled_hotkeys_on_mount() {
    assert!(
        HOST_HTML.contains("if (Array.isArray(incoming.hotkeys)) CONS.hotkeys = incoming.hotkeys;"),
        "显示窗要从 apply.config 收下热键表"
    );
    assert!(
        HOST_HTML.contains("resumeEnabledHotkeys();"),
        "模型挂上后要恢复开着的热键效果"
    );
    let body = HOST_HTML
        .split("function resumeEnabledHotkeys()")
        .nth(1)
        .expect("缺 resumeEnabledHotkeys 实现");
    let body = &body[..body.find("\nfunction ").unwrap_or(body.len())];
    assert!(
        body.contains("if (hk.enabled !== true) continue;"),
        "恢复口径必须与控制台 / AI 点播一致：只有显式 true 才算开"
    );
    assert!(
        body.contains("applyHotkeyExpression"),
        "表情热键要走分层恢复（否则第二条把第一条顶掉）"
    );
    assert!(
        !body.contains("'motion'") && !body.contains("'chain'"),
        "动作 / 动作链是瞬时事件，重开时不许替用户重放"
    );
}

/// 用户 2026-12-02：同时打开两条**表情**热键，第一条不能被顶掉。
///
/// 根因是显示窗拿不到 `extraExpressions`（只有控制台分支写 `CONS.config`），
/// 每条表情热键都退回整模 `setExpression` —— 引擎的表达式是互斥的，开第二个
/// 就顶掉第一个。修法：显示窗留一份配置 + 按名字解析 `*.exp3.json` 绝对路径，
/// 落地仍走分层 `setExpressionLayer`。
#[test]
fn host_html_expression_hotkeys_stack_on_layers() {
    // 显示窗也要留配置（`extraExpressions` 只在这份配置里）。
    assert!(
        HOST_HTML.contains("CONS.config = incoming;"),
        "显示窗必须缓存 apply 带来的配置"
    );
    // 名字 → 绝对路径的解析（model3.json 相对路径要拼模型目录）。
    assert!(HOST_HTML.contains("function resolveExpressionFile("));
    assert!(HOST_HTML.contains("function modelDir("));
    // 层键按热键名区分，两条表情热键才能同时挂着。
    assert!(
        HOST_HTML.contains("var key = 'hk:' + name;"),
        "层键必须按热键名区分"
    );
    // `hotkey-run`（AI 点播 / 试一下）也要走分层，不能退回整模表情。
    assert!(HOST_HTML.contains("// 与开关同一路径：按层叠加"));
    // 引擎实例换掉后登记表必须清空，否则「关」摘不到真正的层。
    assert!(HOST_HTML.contains("hotkeyExprLayers = {};"));
    assert!(HOST_HTML.contains("hotkeyExprSeq = {};"));
    // 关掉时要先作废在途 fetch，慢回来的结果不许把表情重新糊上。
    assert!(HOST_HTML.contains("hotkeyExprSeq[layerName] = (hotkeyExprSeq[layerName] || 0) + 1;"));
}

/// CMD-062 Item 1：DND 判定要认「全屏 / 游戏 / 演示 / 录制」这几种系统状态。
#[test]
fn is_fullscreen_or_dnd_compiles_and_is_callable() {
    // 纯调用：无头会话里 `SHQueryUserNotificationState` 可能失败，那也只是 false。
    let _ = is_fullscreen_or_dnd();
}

/// CMD-062 Item 1：主动反应的提示词按触发原因分语气，且都不泄露「我是定时器」。
#[test]
fn proactive_prompt_matches_trigger_reason() {
    for reason in ["switch", "idle-return", "manual"] {
        let prompt = proactive_prompt(reason);
        assert!(!prompt.trim().is_empty(), "{reason} 的提示词不能为空");
        assert!(!prompt.contains("定时"), "不许把内部触发机制写进提示词");
    }
    assert!(proactive_prompt("idle-return").contains("回来"));
    assert!(proactive_prompt("switch").contains("应用"));
}

/// CMD-062 Item 1：退避只能落在 5..40 分钟之间（翻倍 / 封顶 / 有人理就复位）。
#[test]
fn proactive_cooldown_backoff_is_bounded() {
    if let Ok(mut slot) = PROACTIVE_COOLDOWN_MS.lock() {
        *slot = PROACTIVE_BASE_COOLDOWN_MS;
    }
    assert_eq!(proactive_cooldown_ms(), 5 * 60 * 1000);
    grow_proactive_cooldown();
    assert_eq!(proactive_cooldown_ms(), 10 * 60 * 1000);
    grow_proactive_cooldown();
    grow_proactive_cooldown();
    grow_proactive_cooldown();
    // 已到封顶：再怎么翻倍也不能超过 40 分钟。
    assert_eq!(proactive_cooldown_ms(), 40 * 60 * 1000);
    mark_proactive_interaction();
    assert_eq!(proactive_cooldown_ms(), 5 * 60 * 1000);
}

/// CMD-062 Item 3：`idleMotions` 必须发**完整路径**，引擎才能按路径查到下标。
#[test]
fn idle_motion_files_are_absolute_paths() {
    let dir = std::env::temp_dir().join(format!("lunac-idle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(PET_SIDE_DIR)).unwrap();
    // 造两个动作文件 + 一份旁挂清单（只存名字）。
    for name in ["wave", "idle"] {
        std::fs::write(
            dir.join(format!("{name}.motion3.json")),
            r#"{"Version":3,"FileReferences":{"Curves":[]}}"#,
        )
        .unwrap();
    }
    let model = dir.join("m.model3.json");
    std::fs::write(&model, r#"{"Version":3,"FileReferences":{}}"#).unwrap();
    write_sidecar(
        &dir,
        SIDECAR_UI,
        &json!({ "idleMotions": ["wave", "missing"] }).to_string(),
    )
    .unwrap();

    let files = idle_motion_files(&model.to_string_lossy());
    // 只有能对上文件的那条留下（`missing` 找不到就丢掉）。
    assert_eq!(files.len(), 1, "应该只解析出 wave 一条：{files:?}");
    let file = files[0].get("file").and_then(Value::as_str).unwrap();
    assert!(
        file.ends_with("wave.motion3.json"),
        "必须发完整路径，实际是 {file}"
    );
    assert!(
        std::path::Path::new(file).is_absolute(),
        "路径必须是绝对路径（引擎按下标表查）：{file}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// CMD-062 Item 4：原生菜单必须是那 6 条顶层项（「调整模型」带 4 项子菜单）。
///
/// 这是菜单与宿主之间唯一的契约：少一条，用户就少一个入口。只在 windows 上编，
/// 因为菜单构造代码本身在 `windows_host` 里。
#[cfg(windows)]
#[test]
fn native_context_menu_items_are_present() {
    let src = concat!(include_str!("mod.rs"), include_str!("config.rs"), include_str!("models.rs"), include_str!("bridge.rs"), include_str!("console.rs"), include_str!("hotkeys.rs"), include_str!("import.rs"), include_str!("persona.rs"), include_str!("proactive.rs"), include_str!("screen.rs"), include_str!("sidecar.rs"), include_str!("windows_host/mod.rs"), include_str!("windows_host/window.rs"), include_str!("windows_host/webview.rs"), include_str!("windows_host/display.rs"), include_str!("windows_host/menu.rs"), include_str!("windows_host/messages.rs"));
    // 只看菜单构造那一段：别处的同名字符串（提示词之类）不该误判成菜单项。
    let start = src.find("fn show_context_menu").expect("找不到 show_context_menu");
    let body = &src[start..start + src[start..].find("fn rebuild_webview").unwrap_or(0)];
    for label in [
        "打开控制台",
        "调整模型",
        "置顶",
        "穿透",
        "重置模型大小",
        "重置视窗位置",
        "主动反应",
        "刷新模型",
        "更换形象",
        "关闭桌宠",
    ] {
        assert!(body.contains(label), "原生菜单缺了「{label}」");
    }
    // 收尾两步：菜单句柄要删，且要排掉 `TrackPopupMenuEx` 留下的空消息。
    assert!(body.contains("DestroyMenu"));
    assert!(body.contains("WM_NULL"));
    // 菜单必须在窗口线程里从消息分支调起，不能在 COM 回调里直接弹。
    assert!(src.contains("WM_PET_CONTEXT_MENU"));
    // CMD-076 Item 4：菜单是 Lunac 深色的 owner-draw（不再用系统浅色默认样式）。
    assert!(src.contains("MFT_OWNERDRAW"));
    assert!(src.contains("insert_owner_item"));
    assert!(src.contains("fn draw_owner_menu"));
    assert!(src.contains("WM_MEASUREITEM"));
    assert!(src.contains("WM_DRAWITEM"));
}

/// CMD-076 Item 1：快速退出必须存在且真的接在 `lunac_log_shutdown` 上。
#[test]
fn shutdown_fast_teardown_is_wired() {
    let pet_src = concat!(include_str!("mod.rs"), include_str!("config.rs"), include_str!("models.rs"), include_str!("bridge.rs"), include_str!("console.rs"), include_str!("hotkeys.rs"), include_str!("import.rs"), include_str!("persona.rs"), include_str!("proactive.rs"), include_str!("screen.rs"), include_str!("sidecar.rs"), include_str!("windows_host/mod.rs"), include_str!("windows_host/window.rs"), include_str!("windows_host/webview.rs"), include_str!("windows_host/display.rs"), include_str!("windows_host/menu.rs"), include_str!("windows_host/messages.rs"));
    assert!(pet_src.contains("pub fn shutdown()"));
    // 隐藏两个窗口 + 400ms 上限 + 20ms 轮询。
    assert!(pet_src.contains("SW_HIDE"));
    assert!(pet_src.contains("from_millis(400)"));
    assert!(pet_src.contains("from_millis(20)"));
    assert!(pet_src.contains("crate::mouse_hook::stop()"));
    assert!(pet_src.contains("stop_proactive_worker()"));
    let lib_src = include_str!("../lib.rs");
    assert!(
        lib_src.contains("pet::shutdown();"),
        "lunac_log_shutdown 必须调 pet::shutdown()"
    );
}

/// CMD-076 Item 2 / 3 / 4：页面契约（Esc 清空、未选用、穿透确认、热键落盘翻转）。
#[test]
fn cmd_076_page_and_hotkey_contracts() {
    assert!(HOST_HTML.contains("function clearHotkeyKeys"));
    assert!(HOST_HTML.contains("data-hk-index"));
    assert!(HOST_HTML.contains("未选用"));
    assert!(HOST_HTML.contains("开启鼠标穿透后，按住 Alt + 鼠标右键可呼出桌宠菜单，确定开启吗？"));
    let pet_src = concat!(include_str!("mod.rs"), include_str!("config.rs"), include_str!("models.rs"), include_str!("bridge.rs"), include_str!("console.rs"), include_str!("hotkeys.rs"), include_str!("import.rs"), include_str!("persona.rs"), include_str!("proactive.rs"), include_str!("screen.rs"), include_str!("sidecar.rs"), include_str!("windows_host/mod.rs"), include_str!("windows_host/window.rs"), include_str!("windows_host/webview.rs"), include_str!("windows_host/display.rs"), include_str!("windows_host/menu.rs"), include_str!("windows_host/messages.rs"));
    assert!(pet_src.contains("persist_hotkey_enabled"));
    assert!(pet_src.contains("fn confirm_click_through"));
    assert!(pet_src.contains("deliver_alt_rclick"));
}

#[test]
fn host_html_has_eight_edge_resize_strips() {
    // 8 条边 / 角各要有自己的抓取区，且方向名与 `edge_hit_test` 认的名字一致。
    for edge in ["n", "s", "e", "w", "ne", "nw", "se", "sw"] {
        let needle = format!("data-edge=\"{edge}\"");
        assert!(HOST_HTML.contains(&needle), "缺了方向 {edge} 的抓取区");
        assert!(edge_hit_test(edge).is_some(), "方向 {edge} 没有命中码");
    }
    // 页面只报方向、由宿主接管拖拽循环：这两条消息名必须对得上。
    assert!(HOST_HTML.contains("'resize-edge'"));
    assert!(HOST_HTML.contains("syncResizeEdges"));
    // 引擎缺失提示必须指到新路径（旧的 `<exe>\\Modules\\pet\\engine\\` 会把人指到空目录）。
    assert!(HOST_HTML.contains("plugins\\\\pet\\\\engine\\\\"));
    assert!(!HOST_HTML.contains("Modules\\\\pet\\\\engine"));
}

#[test]
fn engine_assets_reject_traversal_and_absolute_paths() {
    let root = temp_dir("engine-traversal");
    let engine = root.join("plugins").join("pet").join("engine");
    std::fs::create_dir_all(engine.join("sub")).unwrap();
    std::fs::write(engine.join("ok.js"), "console.log(1)").unwrap();
    std::fs::write(engine.join("sub").join("deep.js"), "x").unwrap();
    std::fs::create_dir_all(root.join("config")).unwrap();
    std::fs::write(root.join("config").join("ai.json"), "{}").unwrap();

    // 正常相对路径（含子目录）照旧可读。
    let ok = safe_engine_asset(&engine, "ok.js").expect("引擎目录内的普通文件");
    assert_eq!(ok, engine.join("ok.js").canonicalize().unwrap());
    assert!(safe_engine_asset(&engine, "sub/deep.js").is_ok());

    // 越界：三条都必须 Traversal。
    for rest in [
        "../../../config/ai.json",
        "sub/../../config/ai.json",
        "..\\..\\..\\config\\ai.json",
    ] {
        assert_eq!(
            safe_engine_asset(&engine, rest),
            Err(EngineAssetError::Traversal),
            "越界路径必须被拒：{rest}"
        );
    }
    // 绝对 / 盘符 / UNC / 编码残留 / 空 一律拒。
    for rest in [
        "/etc/passwd",
        "C:/Windows/win.ini",
        "\\\\server\\share\\a.js",
        "%2e%2e/config/ai.json",
        "",
    ] {
        assert_eq!(
            safe_engine_asset(&engine, rest),
            Err(EngineAssetError::Traversal),
            "非普通相对路径必须被拒：{rest}"
        );
    }
    // CMD-054：**词法合法但盘上没有** 必须是 Missing（→ 404），不是 Traversal（→ 403）。
    // 引擎没装时用户看到「缺 live2d-engine.js」，而不是一句会被误读成「被拦截」的 403。
    assert_eq!(
        safe_engine_asset(&engine, "live2d-engine.js"),
        Err(EngineAssetError::Missing)
    );
    assert_eq!(
        safe_engine_asset(&engine, "sub/nope.js"),
        Err(EngineAssetError::Missing)
    );
    // 引擎目录整个不存在：也是 Missing（另一台只拷了 exe 的机器就是这个形状）。
    let absent = root.join("plugins").join("pet").join("engine-missing");
    assert_eq!(
        safe_engine_asset(&absent, "live2d-engine.js"),
        Err(EngineAssetError::Missing)
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// CMD-054：8 个方向名 → Win32 命中测试码，一个都不能错位。
///
/// 错位的后果是「抓右下角窗口朝左上跳」，而且只靠肉眼看不出是哪条映射反了。
#[test]
fn edge_hit_test_maps_all_eight_directions() {
    let expected = [
        ("n", 12u32),
        ("s", 15),
        ("e", 11),
        ("w", 10),
        ("ne", 14),
        ("nw", 13),
        ("se", 17),
        ("sw", 16),
    ];
    for (edge, ht) in expected {
        assert_eq!(edge_hit_test(edge), Some(ht), "方向 {edge} 的命中码不对");
    }
    // 未知 / 空 / 大小写不同 一律 None（调用方据此静默丢弃，不去动窗口）。
    for edge in ["", "x", "SE", "center", "north"] {
        assert_eq!(edge_hit_test(edge), None, "未知方向必须拒掉：{edge}");
    }
    // 8 个码互不相同：有两个方向撞码就说明表写重了。
    let mut codes: Vec<u32> = expected.iter().map(|(_, ht)| *ht).collect();
    codes.sort_unstable();
    codes.dedup();
    assert_eq!(codes.len(), 8);
}

#[test]
fn config_path_uses_the_state_apps_bucket() {
    let p = config_path(std::path::Path::new("C:/lunac"));
    assert_eq!(
        p,
        std::path::Path::new("C:/lunac")
            .join("state")
            .join("apps")
            .join("pet")
            .join("lunac.pet.v1.json")
    );
}

#[test]
fn mime_matches_extensions() {
    assert_eq!(mime_of(std::path::Path::new("a.png")), "image/png");
    assert_eq!(mime_of(std::path::Path::new("a.MODEL3.JSON")), "application/json; charset=utf-8");
    assert_eq!(mime_of(std::path::Path::new("a.moc3")), "application/octet-stream");
}

// ── CMD-034 ──────────────────────────────────────────────────

/// Item 4：人格只有一份，落在 `<exe>/config/pet-persona.md`。
#[test]
fn persona_path_is_config_not_moduledata() {
    let path = persona_path();
    assert!(
        path.ends_with(
            std::path::Path::new("config")
                .join("pet")
                .join("pet-persona.md")
        ),
        "人格必须在 config/pet/ 下：{}",
        path.display()
    );
    // 旧位置仍在（回落读用），且与新位置不同。
    let legacy = persona_legacy_path();
    assert!(legacy.ends_with(
        std::path::Path::new("state")
            .join("apps")
            .join("pet")
            .join("pet-persona.md")
    ));
    assert_ne!(path, legacy);
    // 与 `memory.rs` 同一口径：那边也是 `<root>/config/pet/pet-persona.md`。
    let root = path
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .unwrap_or(&path);
    assert_eq!(crate::memory::pet_persona_path(root), path);
}

/// Item 4：旧位置 `ModuleData/pet/pet-persona.md` 只在读不到新文件时回落，并顺手迁移。
#[test]
fn persona_migrates_from_plugin_data_once() {
    let root = temp_dir("persona-migrate");
    let new_path = root.join("config").join("pet").join("pet-persona.md");
    let legacy = root
        .join("state")
        .join("apps")
        .join("pet")
        .join("pet-persona.md");
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    std::fs::write(&legacy, "旧人格").unwrap();

    // 新文件不存在 ⇒ 读到旧内容，并把它搬到 config/。
    assert_eq!(read_persona_at(&new_path, &legacy), "旧人格");
    assert!(new_path.is_file(), "回落读之后必须已迁移到 config/");
    assert_eq!(std::fs::read_to_string(&new_path).unwrap(), "旧人格");

    // 两边都有 ⇒ 新文件优先（迁移只做一次，不会覆盖用户后来改的内容）。
    std::fs::write(&new_path, "新人格").unwrap();
    assert_eq!(read_persona_at(&new_path, &legacy), "新人格");

    // 都没有 ⇒ 空串（不是 panic）。
    let empty = temp_dir("persona-empty");
    assert_eq!(
        read_persona_at(
            &empty.join("config").join("pet").join("pet-persona.md"),
            &empty.join("state").join("apps").join("pet").join("pet-persona.md")
        ),
        ""
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&empty);
}

/// CMD-081：`persona-activate` 切到另一条桌宠预设，并把正文同步进 `pet-persona.md`。
#[test]
fn persona_activate_switches_pet_preset_and_syncs_md() {
    let root = temp_dir("persona-activate");
    let seed = json!({
        "activeAiId": "ai-a",
        "activePetId": "pet-a",
        "personas": [
            { "id": "ai-a", "name": "AI", "scope": "ai", "role": "", "prompt": "AI ONLY" },
            { "id": "pet-a", "name": "Pet A", "scope": "pet", "role": "", "prompt": "PET A" },
            { "id": "pet-b", "name": "Pet B", "scope": "both", "role": "", "prompt": "PET B" }
        ]
    });
    crate::chat_settings::save_personas(&root, &seed).expect("seed personas");

    activate_pet_persona_at(&root, "pet-b").expect("activate pet-b");

    let value: Value =
        serde_json::from_str(&crate::chat_settings::personas_json(&root)).expect("json");
    assert_eq!(value["activePetId"], "pet-b");
    assert_eq!(
        std::fs::read_to_string(root.join("config").join("pet").join("pet-persona.md"))
            .unwrap(),
        "PET B"
    );
    // 只动桌宠侧：AI 的激活项与人格文件不受影响。
    assert_eq!(value["activeAiId"], "ai-a");
    assert_eq!(
        std::fs::read_to_string(root.join("config").join("ai").join("persona.md")).unwrap(),
        "AI ONLY"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// CMD-081：保存 / 合并桌宠人格只更新当前激活桌宠预设，AI 专属预设原样保留。
#[test]
fn persona_save_updates_only_active_pet_preset() {
    let root = temp_dir("persona-save");
    let seed = json!({
        "activeAiId": "ai-a",
        "activePetId": "pet-a",
        "personas": [
            { "id": "ai-a", "name": "AI", "scope": "ai", "role": "", "prompt": "AI ONLY" },
            { "id": "pet-a", "name": "Pet A", "scope": "pet", "role": "", "prompt": "OLD PET" },
            { "id": "pet-b", "name": "Pet B", "scope": "pet", "role": "", "prompt": "OTHER PET" }
        ]
    });
    crate::chat_settings::save_personas(&root, &seed).expect("seed personas");

    save_persona_text_at(&root, "NEW PET PERSONA").expect("save persona");

    let value: Value =
        serde_json::from_str(&crate::chat_settings::personas_json(&root)).expect("json");
    let personas = value["personas"].as_array().expect("personas");
    let prompt_of = |id: &str| {
        personas
            .iter()
            .find(|persona| persona["id"] == id)
            .and_then(|persona| persona["prompt"].as_str())
            .unwrap_or("")
            .to_string()
    };
    assert_eq!(prompt_of("pet-a"), "NEW PET PERSONA");
    // AI 专属 / 非激活桌宠预设都不能被桌宠人格编辑波及。
    assert_eq!(prompt_of("ai-a"), "AI ONLY");
    assert_eq!(prompt_of("pet-b"), "OTHER PET");
    assert_eq!(
        std::fs::read_to_string(root.join("config").join("pet").join("pet-persona.md"))
            .unwrap(),
        "NEW PET PERSONA"
    );

    // 合并建议走同一条同步路径：`.md` 变长后，激活预设的 prompt 也必须跟上。
    let suggestions = crate::memory::pet_dir(&root).join("PERSONA_SUGGESTIONS.md");
    std::fs::create_dir_all(suggestions.parent().unwrap()).unwrap();
    std::fs::write(&suggestions, "- 说话再温柔一点\n").unwrap();
    let merged: Value = serde_json::from_str(
        &crate::memory::merge_persona_suggestion_json(&root, "说话再温柔一点"),
    )
    .expect("merge json");
    assert_eq!(merged["ok"], true);
    let merged_text = read_persona_for(&root);
    save_persona_text_at(&root, &merged_text).expect("sync merged persona");
    let value: Value =
        serde_json::from_str(&crate::chat_settings::personas_json(&root)).expect("json");
    let personas = value["personas"].as_array().expect("personas");
    let prompt_of = |id: &str| {
        personas
            .iter()
            .find(|persona| persona["id"] == id)
            .and_then(|persona| persona["prompt"].as_str())
            .unwrap_or("")
            .to_string()
    };
    assert_eq!(prompt_of("pet-a"), "NEW PET PERSONA\n\n说话再温柔一点");
    assert_eq!(prompt_of("ai-a"), "AI ONLY");
    assert_eq!(prompt_of("pet-b"), "OTHER PET");
    let _ = std::fs::remove_dir_all(&root);
}

/// Item 1：`extraMotions` 的字段名必须是引擎读的 `file`（见 live2d-engine.js 的 `m.file`）。
#[test]
fn extra_motions_use_engine_file_field() {
    let dir = temp_dir("extra-motions");
    let model = dir.join("m.model3.json");
    std::fs::write(&model, "{}").unwrap();
    std::fs::write(dir.join("b.motion3.json"), "{}").unwrap();
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub").join("a.motion3.json"), "{}").unwrap();

    let mut cfg = parse_config("{}");
    cfg.model = model.to_string_lossy().to_string();
    let value = config_with_extra_motions(&cfg);
    let extras = value["extraMotions"].as_array().expect("必须是数组");
    assert_eq!(extras.len(), 2);
    for entry in extras {
        // 引擎的 `filter(m => m && m.file)`：没有 `file` 的条目会被整条丢掉。
        let file = entry["file"].as_str().expect("每条都必须有 file 字段");
        assert!(file.ends_with(".motion3.json"), "file 必须是绝对路径：{file}");
        assert_eq!(entry["path"].as_str(), Some(file));
        assert!(entry["name"].is_string());
    }

    // 没模型 ⇒ 空数组（不是 null；页面 `c.extraMotions || []` 走同一路）。
    let empty = config_with_extra_motions(&parse_config("{}"));
    assert_eq!(empty["extraMotions"], json!([]));
    assert_eq!(empty["physicsOutputs"], json!([]));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Item 1：物理输出清单跟着配置一起下发（调试页滑条据此过滤）。
#[test]
fn config_payload_carries_physics_outputs() {
    let dir = temp_dir("physics-out");
    let model = dir.join("m.model3.json");
    let physics = dir.join("m.physics3.json");
    std::fs::write(
        &model,
        r#"{"FileReferences":{"Physics":"m.physics3.json"}}"#,
    )
    .unwrap();
    std::fs::write(
        &physics,
        r#"{"PhysicsSettings":[{"Output":[{"Destination":{"Id":"ParamHairFront"}},
            {"Destination":{"Id":"ParamHairBack"}}]}]}"#,
    )
    .unwrap();
    let mut cfg = parse_config("{}");
    cfg.model = model.to_string_lossy().to_string();
    let value = config_with_extra_motions(&cfg);
    let outs: Vec<String> = value["physicsOutputs"]
        .as_array()
        .expect("必须是数组")
        .iter()
        .filter_map(|v| v.as_str().map(|s| s.to_string()))
        .collect();
    assert_eq!(outs, vec!["ParamHairFront", "ParamHairBack"]);
    // `config_payload` 是发往页面的那条消息（`apply`），必须带同样的字段。
    let payload: Value = serde_json::from_str(&config_payload(&cfg)).unwrap();
    assert_eq!(payload["type"], "apply");
    assert_eq!(payload["config"]["physicsOutputs"], value["physicsOutputs"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Item 1：控制台的缩放滑条（百分比）与偏移一起落盘 —— 只记 scale 会让形象跳回中心。
#[test]
fn scale_message_persists_offsets_as_integers() {
    // 纯函数口径：与 `handle_display_message("scale")` 里的一致（有限值取整，否则归零）。
    assert_eq!(round_offset(12.7), 13.0);
    assert_eq!(round_offset(12.4), 12.0);
    assert_eq!(round_offset(-3.2), -3.0);
    assert_eq!(round_offset(f64::NAN), 0.0);
    assert_eq!(round_offset(f64::INFINITY), 0.0);
}

// ── CMD-060 ──────────────────────────────────────────────────

/// Item 1：模型文件夹扫描必须**递归**进子目录，五类文件都要认。
///
/// 只扫一层时，`模型名/motions/`、`模型名/Export/` 里的动作 / 热键全部看不见，
/// 导入完就是「动作 0 个、热键 0 条」。
#[test]
fn scan_model_folder_recurses_into_subdirectories() {
    let dir = temp_dir("scan-recursive");
    std::fs::create_dir_all(dir.join("motions")).unwrap();
    std::fs::create_dir_all(dir.join("Export")).unwrap();
    std::fs::write(dir.join("cat.model3.json"), "{}").unwrap();
    std::fs::write(dir.join("motions").join("wave.motion3.json"), "{}").unwrap();
    std::fs::write(dir.join("motions").join("smile.exp3.json"), "{}").unwrap();
    std::fs::write(dir.join("Export").join("keys.vtube.json"), "{}").unwrap();
    std::fs::write(dir.join("cat.cdi3.json"), "{}").unwrap();
    // 不相干的文件不许进结果。
    std::fs::write(dir.join("motions").join("readme.txt"), "x").unwrap();

    let scan = scan_model_folder(&dir.to_string_lossy()).expect("扫描应成功");
    let names = |key: &str| -> Vec<String> {
        scan[key]
            .as_array()
            .unwrap_or_else(|| panic!("{key} 必须是数组"))
            .iter()
            .map(|v| {
                v.as_str()
                    .unwrap()
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap()
                    .to_string()
            })
            .collect()
    };
    assert_eq!(names("model3"), vec!["cat.model3.json"]);
    assert_eq!(names("cdi3"), vec!["cat.cdi3.json"]);
    assert_eq!(names("motion3"), vec!["wave.motion3.json"], "子目录里的动作要算进来");
    assert_eq!(names("exp3"), vec!["smile.exp3.json"], "子目录里的表情要算进来");
    assert_eq!(names("vtube"), vec!["keys.vtube.json"], "Export/ 里的热键表要算进来");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Item 1：VTS 的两种导出写法都要能解析出键位。
///
/// VTS 自己导的是 PascalCase（`Name` / `Action` / `File` / `Triggers`），
/// 旧导出是 camelCase（`name` / `action` / `file` / `hotkey`）。只认一种就漏条目。
#[test]
fn vtube_import_accepts_pascal_case_and_triggers() {
    let dir = temp_dir("vtube-pascal");
    let file = dir.join("hotkeys.vtube.json");
    std::fs::write(
        &file,
        serde_json::json!({
            "Hotkeys": [
                {
                    "Name": "挥手",
                    "Action": "TriggerAnimation",
                    "File": "motions/挥手.motion3.json",
                    "Triggers": { "Trigger1": "LeftControl", "Trigger2": "Key1" }
                },
                {
                    "Name": "微笑",
                    "Action": "TriggerExpression",
                    "File": "expressions/微笑.exp3.json",
                    "Hotkey": "LeftShift+Key2"
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let (items, error) = read_vtube_hotkeys(&file.to_string_lossy());
    assert!(error.is_empty(), "不该报错：{error}");
    assert_eq!(items.len(), 2, "两条都要导入：{items:?}");
    // PascalCase + Triggers → 规范键位串。
    assert_eq!(items[0]["keys"], json!("Ctrl+1"), "Triggers 要翻成 Ctrl+1：{items:?}");
    assert_eq!(items[0]["actionType"], json!("motion"));
    assert_eq!(items[0]["action"]["name"], json!("挥手"));
    // camelCase 的 `Hotkey` 继续可用。
    assert_eq!(items[1]["keys"], json!("Shift+2"));
    assert_eq!(items[1]["actionType"], json!("expression"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Item 1：导入模型文件夹时，文件夹里自带的 `*.vtube.json` 自动落成热键表。
#[test]
fn import_hotkeys_from_folder_writes_the_sidecar() {
    let dir = temp_dir("hotkeys-autoload");
    std::fs::create_dir_all(dir.join("Export")).unwrap();
    std::fs::write(
        dir.join("Export").join("a.vtube.json"),
        serde_json::json!({
            "hotkeys": [{ "name": "A", "action": "TriggerAnimation", "file": "a.motion3.json",
                "hotkey": "LeftAlt+Key9" }]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        dir.join("b.vtube.json"),
        serde_json::json!({
            "hotkeys": [{ "name": "B", "action": "TriggerAnimation", "file": "b.motion3.json",
                "hotkey": "LeftAlt+Key8" }]
        })
        .to_string(),
    )
    .unwrap();

    let count = import_hotkeys_from_folder(&dir);
    assert_eq!(count, 2, "两个文件的条目都要进表");
    let hotkeys = read_hotkeys(&dir);
    assert_eq!(hotkeys.len(), 2, "侧车文件里应当是两条：{hotkeys:?}");
    // 跨文件不能撞 id（同一个 `vtube-1` 会让页面 toggle 到错行）。
    let ids: Vec<String> = hotkeys
        .iter()
        .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1], "两条 id 必须不同：{ids:?}");
    // 用户 2026-12-01：导入进来的热键默认**全关**，等用户自己打开。
    assert!(
        hotkeys
            .iter()
            .all(|item| item["enabled"] == Value::Bool(false)),
        "导入不该点亮任何一条：{hotkeys:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 用户 2026-12-01：开关只改自己那一条，别的条目的状态不受影响。
#[test]
fn set_hotkey_enabled_patches_only_that_entry() {
    let dir = temp_dir("hotkeys-patch-one");
    write_sidecar(
        &dir,
        SIDECAR_HOTKEYS,
        &json!({ "hotkeys": [
            { "id": "a", "name": "甲", "keys": "Ctrl+F1", "enabled": false,
              "action": { "type": "expression", "name": "x" } },
            { "id": "b", "name": "乙", "keys": "Ctrl+F2", "enabled": false,
              "action": { "type": "expression", "name": "y" } },
            { "id": "c", "name": "丙", "keys": "Ctrl+F3", "enabled": false,
              "action": { "type": "expression", "name": "z" } }
        ] })
        .to_string(),
    )
    .unwrap();

    // 打开乙：甲 / 丙 必须还是关的。
    let list = set_hotkey_enabled(&dir, "b", "Ctrl+F2", "乙", true).unwrap();
    assert_eq!(list[1]["enabled"], Value::Bool(true));
    assert_eq!(list[0]["enabled"], Value::Bool(false), "甲 不能被顺带打开");
    assert_eq!(list[2]["enabled"], Value::Bool(false), "丙 不能被顺带打开");

    // 再打开丙：乙 的开启状态必须还在（这就是原来「打开一个、另一个掉回去」）。
    let list = set_hotkey_enabled(&dir, "c", "Ctrl+F3", "丙", true).unwrap();
    assert_eq!(list[1]["enabled"], Value::Bool(true), "乙 要保持开着");
    assert_eq!(list[2]["enabled"], Value::Bool(true));
    let disk = read_hotkeys(&dir);
    assert_eq!(disk[1]["enabled"], Value::Bool(true), "落盘的乙也是开的");
    assert_eq!(disk[2]["enabled"], Value::Bool(true), "落盘的丙也是开的");

    // 找得到不到那条：不该报错也不该写坏表。
    assert!(set_hotkey_enabled(&dir, "nope", "", "", true).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 整表保存（录键位 / 改动作类型 / 删条目）不许顺带改开关：`enabled` 以盘上为准。
#[test]
fn whole_table_save_keeps_disk_enabled_flags() {
    let dir = temp_dir("hotkeys-merge-enabled");
    write_sidecar(
        &dir,
        SIDECAR_HOTKEYS,
        &json!({ "hotkeys": [
            { "id": "a", "name": "甲", "keys": "Ctrl+F1", "enabled": true,
              "action": { "type": "expression", "name": "x" } }
        ] })
        .to_string(),
    )
    .unwrap();

    // 页面拿到的是一份「甲 是关的」的旧快照，改完键位整表回写。
    let stale = normalize_hotkeys(Some(&json!([
        { "id": "a", "name": "甲", "keys": "Ctrl+F4", "enabled": false,
          "action": { "type": "expression", "name": "x" } }
    ])));
    let merged = merge_enabled_from_disk(&dir, stale);
    assert_eq!(merged[0]["keys"], json!("Ctrl+F4"), "键位按新值走");
    assert_eq!(
        merged[0]["enabled"],
        Value::Bool(true),
        "开关必须跟着盘上那条，不能被旧快照抹掉"
    );
    // 盘上没有的新条目：保留传进来的值（新录的热键默认关）。
    let fresh = merge_enabled_from_disk(&dir, vec![json!({ "id": "z", "keys": "Ctrl+F9" })]);
    assert_eq!(
        fresh[0].get("enabled"),
        Some(&Value::Bool(false)),
        "新条目默认写入 enabled:false（开关只能由 set_hotkey_enabled 打开）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Item 1：模型目录里的独立 `*.exp3.json` 会进配置（控制台才看得见）。
#[test]
fn config_payload_carries_standalone_expressions() {
    let dir = temp_dir("extra-expressions");
    let model = dir.join("m.model3.json");
    std::fs::create_dir_all(dir.join("expressions")).unwrap();
    std::fs::write(&model, r#"{"FileReferences":{}}"#).unwrap();
    std::fs::write(dir.join("expressions").join("blink.exp3.json"), "{}").unwrap();

    let cfg = parse_config(&json!({ "model": model.to_string_lossy() }).to_string());
    let value = config_with_extra_motions(&cfg);
    let names: Vec<String> = value["extraExpressions"]
        .as_array()
        .expect("必须是数组")
        .iter()
        .map(|item| item["name"].as_str().unwrap_or("").to_string())
        .collect();
    assert_eq!(names, vec!["blink"], "独立的 exp3 要在清单里：{names:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 用户 2026-12-03：重开桌宠时「上次开着的热键」要能自己生效。
///
/// 开关的真相在 `lunac.hotkeys.json` 的 `enabled`，但把效果套到模型上的只有
/// 显示窗（引擎在它那儿）。这份 `apply.config` 不带 `hotkeys` 时显示窗手里是
/// 空表 —— 开关显示「开」，模型上什么都没有。
#[test]
fn config_payload_carries_hotkeys_for_display_window() {
    let dir = temp_dir("config-hotkeys");
    let model = dir.join("m.model3.json");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&model, r#"{"FileReferences":{}}"#).unwrap();
    write_sidecar(
        &dir,
        SIDECAR_HOTKEYS,
        &json!({ "hotkeys": [
            { "id": "a", "name": "去水印", "keys": "0", "enabled": true,
              "action": { "type": "expression", "name": "去水印" } },
            { "id": "b", "name": "拿扇", "keys": "1", "enabled": false,
              "action": { "type": "expression", "name": "拿扇" } }
        ] })
        .to_string(),
    )
    .unwrap();

    let cfg = parse_config(&json!({ "model": model.to_string_lossy() }).to_string());
    let value = config_with_extra_motions(&cfg);
    let list = value["hotkeys"].as_array().expect("config 必须带 hotkeys");
    assert_eq!(list.len(), 2, "两条都要带上：{list:?}");
    assert_eq!(list[0]["enabled"], Value::Bool(true), "开着的那条要如实带着");
    assert_eq!(list[1]["enabled"], Value::Bool(false));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Item 6：抓屏落点固定在 `<缓存>/media/pet-screen/`，且写出的是真 PNG。
///
/// 这里只测「编码 + 落盘」那一段：`BitBlt` 需要**可抓的桌面会话**，
/// 在无交互会话（CI）里系统自己就返回失败，跟本模块的实现无关 ——
/// 把那种环境因素写进断言只会得到一个永远红的测试。
#[test]
fn silent_capture_writes_png_into_the_media_cache() {
    let root = temp_dir("capture-root");
    // 2×2 的纯红 BGRA（alpha 由抓屏那段补，这里刻意给 0 验证不透明补位不在这里做）。
    let pixels = [0u8, 0, 255, 255].repeat(4);
    let path = save_screen_bgra(&root, 2, 2, pixels).expect("编码应成功");
    assert!(path.is_file(), "抓屏文件必须存在：{}", path.display());
    let text = path.to_string_lossy().to_string();
    assert!(
        text.contains("pet-screen"),
        "落点要在 pet-screen 目录里：{text}"
    );
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "必须是 PNG");
    // 尺寸不对 / 像素长度不对：报错而不是写出半张图。
    assert!(save_screen_bgra(&root, 0, 2, vec![0; 16]).is_err());
    assert!(save_screen_bgra(&root, 2, 2, vec![0; 8]).is_err());
    let _ = std::fs::remove_dir_all(&root);
}
