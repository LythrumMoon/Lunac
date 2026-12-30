//! 桌宠路由单元测试（原 `pet.rs` 内联 `mod tests`，原样搬移）。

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
    let capped = clean_ocr_excerpt(&["汉".repeat(CAPTURE_EXCERPT_MAX_CHARS + 100)]);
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
    assert_eq!(
        store["personas"][0]["prompt"],
        "原有提示词\n\n【偏好演进区】\n被编辑后的建议"
    );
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
