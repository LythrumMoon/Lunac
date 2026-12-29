//! 调音路由单元测试（原 `tuning.rs` 内联 `mod tests`，原样搬移）。

use super::*;

use std::sync::{Mutex, OnceLock};

static TEST_ROOT: OnceLock<PathBuf> = OnceLock::new();
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn root() -> &'static Path {
    let path = TEST_ROOT.get_or_init(|| {
        let root = temporary_root("suite");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    });
    path.as_path()
}

fn locked_root() -> std::sync::MutexGuard<'static, ()> {
    let guard = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = dispatch(root(), "POST", "reset", "", b"{}");
    guard
}

fn body(response: &Response) -> Value {
    serde_json::from_str(&response.body).unwrap()
}

fn sample_filters() -> Value {
    json!([
        { "id": "b1", "kind": "peaking", "freqHz": 1000, "gainDb": 3, "q": 1, "on": true },
        { "id": "b2", "kind": "low_shelf", "freqHz": 120, "gainDb": 4, "q": 0.707, "on": true },
        { "id": "b3", "kind": "high_shelf", "freqHz": 9000, "gainDb": -2, "q": 0.707, "on": true }
    ])
}

#[test]
fn state_round_trip_accepts_camel_and_snake_case() {
    let _guard = locked_root();
    let response = dispatch(
        root(),
        "POST",
        "state",
        "",
        br#"{
            "enabled": true,
            "preampDb": -2.5,
            "bass_db": 3.5,
            "trebleDb": 1.5,
            "delayMs": 25,
            "filters": [
                { "id": "f1", "kind": "peaking", "freqHz": 250, "gainDb": 4, "q": 1.2, "on": true }
            ],
            "channelCopy": [{ "from": 0, "to": 1 }]
        }"#,
    );
    assert_eq!(response.status, "200 OK", "{}", response.body);
    let payload = body(&response);
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["state"]["enabled"], true);
    assert_eq!(payload["state"]["preampDb"], -2.5);
    assert_eq!(payload["state"]["bassDb"], 3.5);
    assert_eq!(payload["state"]["filters"][0]["kind"], "peaking");
    assert_eq!(payload["state"]["filters"][0]["freqHz"], 250.0);
    assert_eq!(payload["state"]["channelCopy"][0]["to"], 1);
    assert_eq!(payload["response"]["points"].as_array().unwrap().len(), 240);

    let fetched = body(&dispatch(root(), "GET", "state", "", b""));
    assert_eq!(fetched["state"]["preampDb"], -2.5);
    assert_eq!(fetched["state"]["trebleDb"], 1.5);
}

#[test]
fn accepts_all_ten_engine_filter_kinds() {
    let _guard = locked_root();
    let filters = json!([
        { "id": "k1", "kind": "peaking", "freqHz": 1000, "gainDb": 3, "q": 1, "on": true },
        { "id": "k2", "kind": "low_shelf", "freqHz": 120, "gainDb": 3, "q": 0.707, "on": true },
        { "id": "k3", "kind": "high_shelf", "freqHz": 9000, "gainDb": -3, "q": 0.707, "on": true },
        { "id": "k4", "kind": "low_pass", "freqHz": 800, "q": 0.707, "on": true },
        { "id": "k5", "kind": "high_pass", "freqHz": 120, "q": 0.707, "on": true },
        { "id": "k6", "kind": "band_pass", "freqHz": 1500, "q": 1.4, "on": true },
        { "id": "k7", "kind": "notch", "freqHz": 60, "q": 8, "on": true },
        { "id": "k8", "kind": "all_pass", "freqHz": 500, "q": 0.8, "on": true },
        { "id": "k9", "kind": "low_pass_1", "freqHz": 4000, "on": true },
        { "id": "k10", "kind": "high_pass_1", "freqHz": 80, "on": true }
    ]);
    let response = dispatch(
        root(),
        "POST",
        "state",
        "",
        json!({ "filters": filters }).to_string().as_bytes(),
    );
    assert_eq!(response.status, "200 OK", "{}", response.body);
    let state = body(&dispatch(root(), "GET", "state", "", b""));
    let kinds: Vec<String> = state["state"]["filters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|filter| filter["kind"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(kinds, ALL_KINDS.to_vec());
}

#[test]
fn response_curve_is_240_log_points_with_peak() {
    let _guard = locked_root();
    let response = dispatch(
        root(),
        "POST",
        "state",
        "",
        json!({ "preampDb": -1.0, "filters": sample_filters() })
            .to_string()
            .as_bytes(),
    );
    assert_eq!(response.status, "200 OK", "{}", response.body);
    let curve = body(&dispatch(root(), "GET", "response", "", b""));
    let points = curve["points"].as_array().unwrap();
    assert_eq!(points.len(), 240);
    let first = points.first().unwrap()["freqHz"].as_f64().unwrap();
    let last = points.last().unwrap()["freqHz"].as_f64().unwrap();
    assert!((first - 20.0).abs() < 0.1);
    assert!((last - 20_000.0).abs() < 1.0);
    assert!(curve["peakDb"].as_f64().unwrap().is_finite());
    assert_eq!(curve["sampleRate"], 48_000.0);
    assert_eq!(curve["channels"], 2);
}

#[test]
fn preset_crud_lists_saves_applies_and_protects_builtins() {
    let _guard = locked_root();
    let saved = dispatch(
        root(),
        "POST",
        "presets",
        "",
        br#"{ "name": "Test Chain", "overwrite": true }"#,
    );
    assert_eq!(saved.status, "200 OK", "{}", saved.body);
    let listed = body(&dispatch(root(), "GET", "presets", "", b""));
    assert!(listed["presets"]
        .as_array()
        .unwrap()
        .contains(&json!("flat")));
    assert!(listed["userPresets"]
        .as_array()
        .unwrap()
        .contains(&json!("Test Chain")));

    let applied = dispatch(
        root(),
        "POST",
        "presets/apply",
        "",
        br#"{ "name": "Test Chain" }"#,
    );
    assert_eq!(applied.status, "200 OK", "{}", applied.body);
    assert_eq!(body(&applied)["state"]["preset"], "Test Chain");

    let deleted = dispatch(root(), "DELETE", "presets/Test%20Chain", "", b"");
    assert_eq!(deleted.status, "200 OK", "{}", deleted.body);
    let listed = body(&dispatch(root(), "GET", "presets", "", b""));
    assert!(!listed["userPresets"]
        .as_array()
        .unwrap()
        .contains(&json!("Test Chain")));

    let protected = dispatch(root(), "DELETE", "presets/flat", "", b"");
    assert_eq!(protected.status, "400 Bad Request");
}

#[test]
fn invalid_ranges_are_rejected_with_a_reason() {
    let _guard = locked_root();
    let preamp = dispatch(root(), "POST", "state", "", br#"{ "preampDb": 100 }"#);
    assert_eq!(preamp.status, "400 Bad Request");
    let frequency = dispatch(
        root(),
        "POST",
        "state",
        "",
        br#"{ "filters": [{ "kind": "peaking", "freqHz": 25000, "gainDb": 2, "q": 1 }] }"#,
    );
    assert_eq!(frequency.status, "400 Bad Request");
    let gain = dispatch(
        root(),
        "POST",
        "state",
        "",
        br#"{ "filters": [{ "kind": "peaking", "freqHz": 1000, "gainDb": 31, "q": 1 }] }"#,
    );
    assert_eq!(gain.status, "400 Bad Request");
    let delay = dispatch(root(), "POST", "state", "", br#"{ "delayMs": 6000 }"#);
    assert_eq!(delay.status, "400 Bad Request");
    assert!(!body(&delay)["error"].as_str().unwrap().is_empty());
}

#[test]
fn enabled_and_reset_keep_the_master_switch_clean() {
    let _guard = locked_root();
    let enabled = dispatch(root(), "POST", "enabled", "", br#"{ "enabled": true }"#);
    assert_eq!(enabled.status, "200 OK", "{}", enabled.body);
    assert_eq!(body(&enabled)["state"]["enabled"], true);

    let reset_response = dispatch(root(), "POST", "reset", "", br#"{ "enabled": true }"#);
    assert_eq!(reset_response.status, "200 OK", "{}", reset_response.body);
    let state = body(&reset_response);
    assert_eq!(state["state"]["enabled"], true);
    assert_eq!(state["state"]["preset"], "flat");

    let disabled = dispatch(root(), "POST", "enabled", "", br#"{ "enabled": false }"#);
    assert_eq!(body(&disabled)["state"]["enabled"], false);
}

#[test]
fn probe_reports_engine_and_idle_fallback() {
    let _guard = locked_root();
    let probe = dispatch(root(), "GET", "probe", "", b"");
    assert_eq!(probe.status, "200 OK");
    let payload = body(&probe);
    assert_eq!(payload["engine"], "tuning-engine");
    assert_eq!(payload["sampleRate"], 48_000.0);
    assert_eq!(payload["channels"], 2);
    assert_eq!(payload["probe"]["engine"], "tuning-engine");
}

#[test]
fn phase2_chain_fields_round_trip_and_validate() {
    let _guard = locked_root();
    let updated = dispatch(
        root(),
        "POST",
        "state",
        "",
        json!({
            "balance": -0.3,
            "leftDampingDb": -2.5,
            "right_damping_db": -1.0,
            "leftDelayUs": 200,
            "rightDelayUs": 60,
            "crossfeedMode": "jan_meier",
            "crossfeedStrength": 0.7,
            "stereoWidth": 1.35,
            "autoPreamp": true
        })
        .to_string()
        .as_bytes(),
    );
    assert_eq!(updated.status, "200 OK", "{}", updated.body);
    let state = body(&updated);
    assert_eq!(state["state"]["balance"], -0.3);
    assert_eq!(state["state"]["leftDampingDb"], -2.5);
    assert_eq!(state["state"]["rightDampingDb"], -1.0);
    assert_eq!(state["state"]["leftDelayUs"], 200.0);
    assert_eq!(state["state"]["rightDelayUs"], 60.0);
    assert_eq!(state["state"]["crossfeedMode"], "jan_meier");
    assert_eq!(state["state"]["crossfeedStrength"], 0.7);
    assert_eq!(state["state"]["stereoWidth"], 1.35);
    assert_eq!(state["state"]["autoPreamp"], true);

    // 只带一个字段的补丁：其余八个保持原值
    let partial = dispatch(root(), "POST", "state", "", br#"{ "stereo_width": 0.8 }"#);
    assert_eq!(partial.status, "200 OK", "{}", partial.body);
    let state = body(&partial);
    assert_eq!(state["state"]["stereoWidth"], 0.8);
    assert_eq!(state["state"]["balance"], -0.3);
    assert_eq!(state["state"]["crossfeedMode"], "jan_meier");
    assert_eq!(state["state"]["autoPreamp"], true);

    // 越界 / 未知模式一律 400
    for bad in [
        r#"{ "balance": 1.5 }"#,
        r#"{ "leftDampingDb": 2.0 }"#,
        r#"{ "leftDelayUs": -1 }"#,
        r#"{ "crossfeedStrength": 1.5 }"#,
        r#"{ "stereoWidth": 2.5 }"#,
        r#"{ "crossfeedMode": "meier" }"#,
    ] {
        let rejected = dispatch(root(), "POST", "state", "", bad.as_bytes());
        assert_eq!(rejected.status, "400 Bad Request", "{bad} -> {}", rejected.body);
    }
    let after = body(&dispatch(root(), "GET", "state", "", b""));
    assert_eq!(after["state"]["stereoWidth"], 0.8, "被拒的补丁不能改动状态");
}

#[test]
fn meter_route_returns_the_live_snapshot() {
    let _guard = locked_root();
    let meter = dispatch(root(), "GET", "meter", "", b"");
    assert_eq!(meter.status, "200 OK", "{}", meter.body);
    let payload = body(&meter);
    assert_eq!(payload["ok"], true);
    for key in [
        "peakL",
        "peakR",
        "rmsL",
        "rmsR",
        "peakDbL",
        "peakDbR",
        "rmsDbL",
        "rmsDbR",
        "clippedSamples",
        "autoPreampReductionDb",
    ] {
        assert!(payload["meter"].get(key).is_some(), "meter 缺字段 {key}");
    }
    assert!(payload["meter"]["peakL"].as_f64().is_some());
}

#[test]
fn eapo_import_and_export_round_trip_through_the_routes() {
    let _guard = locked_root();
    let text = "Preamp: -5.5 dB\nFilter 1: ON PK Fc 1000 Hz Gain 2.5 dB Q 1.41\nFilter 2: ON HSC Fc 9000 Hz Gain -3.0 dB Q 0.71\nDelay: 4 ms\n";
    let imported = dispatch(
        root(),
        "POST",
        "eapo/import",
        "",
        json!({ "text": text }).to_string().as_bytes(),
    );
    assert_eq!(imported.status, "200 OK", "{}", imported.body);
    let payload = body(&imported);
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["state"]["preset"], "custom");
    assert_eq!(payload["state"]["preampDb"], -5.5);
    assert_eq!(payload["state"]["filters"].as_array().unwrap().len(), 2);
    assert_eq!(payload["state"]["filters"][1]["kind"], "high_shelf");
    assert_eq!(payload["state"]["delayMs"], 4.0);
    assert_eq!(payload["response"]["points"].as_array().unwrap().len(), 240);

    let exported = dispatch(root(), "GET", "eapo/export", "", b"");
    assert_eq!(exported.status, "200 OK", "{}", exported.body);
    let payload = body(&exported);
    assert_eq!(payload["ok"], true);
    let out = payload["text"].as_str().unwrap();
    assert!(out.starts_with("Preamp: -5.5 dB"), "{out}");
    assert!(out.contains("Filter 1: ON PK Fc 1000 Hz"), "{out}");
    assert!(out.contains("Delay: 4 ms"), "{out}");

    // 缺 text / 解析失败都要 400
    let missing = dispatch(root(), "POST", "eapo/import", "", br#"{}"#);
    assert_eq!(missing.status, "400 Bad Request");
    let broken = dispatch(
        root(),
        "POST",
        "eapo/import",
        "",
        json!({ "text": "Bogus: 1\n" }).to_string().as_bytes(),
    );
    assert_eq!(broken.status, "400 Bad Request", "{}", broken.body);
    let state = body(&dispatch(root(), "GET", "state", "", b""));
    assert_eq!(state["state"]["preampDb"], -5.5, "失败的导入不能改动状态");
}

#[test]
fn global_restore_route_is_idempotent_and_reports_restored_flag() {
    let _guard = locked_root();
    // 没有接管记录时 restore 是 200 + restored=false（不是错误）。
    let response = dispatch(root(), "POST", "global/restore", "", b"");
    assert_eq!(response.status, "200 OK", "{}", response.body);
    let payload = body(&response);
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["restored"], false);

    // 再调一次：幂等，仍然 200 且 restored 仍为 false。
    let again = dispatch(root(), "POST", "global/restore", "", b"");
    assert_eq!(again.status, "200 OK", "{}", again.body);
    assert_eq!(body(&again)["restored"], false);
}

#[test]
fn startup_recovery_is_skipped_when_global_mode_is_still_active() {
    let _guard = locked_root();
    // 音频模式是 internal 且没有接管记录：启动自愈什么都不做。
    let _ = dispatch(root(), "POST", "global/mode", "", br#"{ "mode": "internal" }"#);
    assert!(!lunac_core::global_audio::recover_default_output_on_startup(root()));
}

#[test]
fn global_status_reports_mode_devices_and_cable_flags() {
    let _guard = locked_root();
    let response = dispatch(root(), "GET", "global/status", "", b"");
    assert_eq!(response.status, "200 OK", "{}", response.body);
    let payload = body(&response);
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["mode"], "internal");
    assert_eq!(payload["running"], false);
    assert!(payload["outputDevices"].is_array(), "{}", response.body);
    assert!(payload.get("vbcableInstalled").is_some());
    assert!(payload.get("cableInputName").is_some());
    assert!(payload.get("cableOutputName").is_some());
    assert!(payload.get("selectedOutput").is_some());
    assert!(payload.get("error").is_some());
    // 输出列表里绝不能出现会形成回环的 VB-Audio 播放端点。
    for device in payload["outputDevices"].as_array().unwrap() {
        let name = device["name"].as_str().unwrap_or("");
        assert!(
            !lunac_core::global_audio::is_vbcable_output(name),
            "CABLE Input 不能出现在可选输出里：{name}"
        );
        assert!(device.get("id").is_some());
        assert!(device.get("isDefault").is_some());
    }
}

#[test]
fn global_mode_without_vbcable_returns_409() {
    let _guard = locked_root();
    // 强制「没装」：无论测试机是否真的装了 VB-Cable，这条分支都必须确定性地跑到。
    std::env::set_var("LUNAC_VBCABLE_FORCE_ABSENT", "1");
    let status = body(&dispatch(root(), "GET", "global/status", "", b""));
    let response = dispatch(
        root(),
        "POST",
        "global/mode",
        "",
        br#"{ "mode": "global", "outputDevice": "Speakers" }"#,
    );
    std::env::remove_var("LUNAC_VBCABLE_FORCE_ABSENT");
    assert_eq!(status["vbcableInstalled"], false);
    assert_eq!(response.status, "409 Conflict", "{}", response.body);
    let payload = body(&response);
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["code"], "VBCABLE_NOT_INSTALLED");
    assert!(!payload["error"].as_str().unwrap_or("").is_empty());
}

#[test]
fn global_mode_switches_back_to_internal() {
    let _guard = locked_root();
    let response = dispatch(
        root(),
        "POST",
        "global/mode",
        "",
        br#"{ "mode": "internal" }"#,
    );
    assert_eq!(response.status, "200 OK", "{}", response.body);
    let payload = body(&response);
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["mode"], "internal");
    assert_eq!(payload["running"], false);
    // 非法的 mode 必须 400，且不能改状态。
    let bad = dispatch(root(), "POST", "global/mode", "", br#"{ "mode": "nope" }"#);
    assert_eq!(bad.status, "400 Bad Request", "{}", bad.body);
    let after = body(&dispatch(root(), "GET", "global/status", "", b""));
    assert_eq!(after["mode"], "internal");
}

#[test]
fn global_mode_forwards_buffer_profile_and_status_telemetry_fields() {
    let _guard = locked_root();
    let response = dispatch(
        root(),
        "POST",
        "global/mode",
        "",
        br#"{ "mode": "internal", "bufferProfile": "low-latency" }"#,
    );
    assert_eq!(response.status, "200 OK", "{}", response.body);
    let payload = body(&response);
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["bufferProfile"], "low_latency");
    for key in [
        "latencyMs",
        "underrunCount",
        "inputSampleRate",
        "outputSampleRate",
    ] {
        assert!(payload.get(key).is_some(), "global status 缺字段 {key}");
    }

    // 档位必须持久化：下一次 GET 仍然看得到。
    let fetched = body(&dispatch(root(), "GET", "global/status", "", b""));
    assert_eq!(fetched["bufferProfile"], "low_latency");

    // 未知档位规范化成 standard（snake_case 入参同样认）。
    let normalized = dispatch(
        root(),
        "POST",
        "global/mode",
        "",
        br#"{ "mode": "internal", "buffer_profile": "turbo" }"#,
    );
    assert_eq!(normalized.status, "200 OK", "{}", normalized.body);
    assert_eq!(body(&normalized)["bufferProfile"], "standard");

    // 收尾：恢复默认档位，避免影响共享状态上的其它用例。
    let _ = dispatch(
        root(),
        "POST",
        "global/mode",
        "",
        br#"{ "mode": "internal", "bufferProfile": "standard" }"#,
    );
}

#[test]
fn fr_predict_returns_headphone_eq_and_predicted_columns() {
    let _guard = locked_root();
    let chain = dispatch(
        root(),
        "POST",
        "state",
        "",
        json!({
            "preampDb": -3.0,
            "filters": [
                { "kind": "peaking", "freqHz": 1000, "gainDb": 6, "q": 1.0, "on": true }
            ]
        })
        .to_string()
        .as_bytes(),
    );
    assert_eq!(chain.status, "200 OK", "{}", chain.body);

    let fr_text = "# AutoEQ style\n20 0\n1000 3\n20000 -2\n";
    let response = dispatch(
        root(),
        "POST",
        "fr-predict",
        "",
        json!({ "frText": fr_text, "includePreamp": true, "includeShelves": true })
            .to_string()
            .as_bytes(),
    );
    assert_eq!(response.status, "200 OK", "{}", response.body);
    let payload = body(&response);
    assert_eq!(payload["ok"], true);
    let points = payload["points"].as_array().unwrap();
    assert_eq!(points.len(), 240);
    assert!((points[0]["freqHz"].as_f64().unwrap() - 20.0).abs() < 0.01);
    assert!((points[239]["freqHz"].as_f64().unwrap() - 20_000.0).abs() < 1.0);

    let at_1k = points
        .iter()
        .min_by(|a, b| {
            let da = (a["freqHz"].as_f64().unwrap() - 1000.0).abs();
            let db = (b["freqHz"].as_f64().unwrap() - 1000.0).abs();
            da.partial_cmp(&db).unwrap()
        })
        .unwrap();
    let headphone = at_1k["headphoneDb"].as_f64().unwrap();
    let eq = at_1k["eqDb"].as_f64().unwrap();
    let predicted = at_1k["predictedDb"].as_f64().unwrap();
    assert!((headphone - 3.0).abs() < 0.01, "headphoneDb={headphone}");
    assert!((eq - 3.0).abs() < 0.25, "eqDb={eq}");
    assert!((predicted - (headphone + eq)).abs() < 1e-4);

    // 省略 preamp：整条 EQ 曲线整体下移约 3dB；snake_case 入参也认。
    let no_preamp = dispatch(
        root(),
        "POST",
        "fr-predict",
        "",
        json!({
            "fr_text": fr_text,
            "include_preamp": false,
            "include_shelves": false
        })
        .to_string()
        .as_bytes(),
    );
    assert_eq!(no_preamp.status, "200 OK", "{}", no_preamp.body);
    let payload = body(&no_preamp);
    let points = payload["points"].as_array().unwrap();
    assert_eq!(points.len(), 240);
    let first_eq = points[0]["eqDb"].as_f64().unwrap();
    assert!(first_eq.abs() < 0.1, "20Hz 无 preamp 应接近 0dB：{first_eq}");

    // 空 / 全是注释的文件没有可用行 ⇒ 400。
    let empty = dispatch(
        root(),
        "POST",
        "fr-predict",
        "",
        json!({ "frText": "# only comments\n" }).to_string().as_bytes(),
    );
    assert_eq!(empty.status, "400 Bad Request", "{}", empty.body);
}

#[test]
fn vbcable_progress_and_cancel_routes_are_available() {
    let _guard = locked_root();
    let progress = body(&dispatch(root(), "GET", "vbcable/progress", "", b""));
    assert_eq!(progress["ok"], true);
    let snapshot = &progress["progress"];
    for key in [
        "active",
        "stage",
        "fileName",
        "downloadedBytes",
        "totalBytes",
        "percent",
        "speedBytesPerSec",
        "vbcableInstalled",
        "error",
    ] {
        assert!(snapshot.get(key).is_some(), "progress missing field {key}");
    }
    assert!(snapshot["stage"].as_str().is_some());
    assert!(snapshot["fileName"].as_str().is_some());

    let cancelled = body(&dispatch(root(), "POST", "vbcable/cancel", "", b""));
    assert_eq!(cancelled["ok"], true);
    assert_eq!(cancelled["cancelled"], true);
}

#[test]
fn vbcable_name_matching_is_case_insensitive() {
    use lunac_core::global_audio::{is_vbcable_input, is_vbcable_output};
    assert!(is_vbcable_output("CABLE Input (VB-Audio Virtual Cable)"));
    assert!(is_vbcable_output("cable input"));
    assert!(is_vbcable_output("VB-AUDIO Virtual Cable"));
    assert!(!is_vbcable_output("Speakers (Realtek High Definition Audio)"));

    assert!(is_vbcable_input("CABLE Output (VB-Audio Virtual Cable)"));
    assert!(is_vbcable_input("cable OUTPUT"));
    assert!(is_vbcable_input("VB-Audio Virtual Cable"));
    assert!(!is_vbcable_input("Microphone (Realtek High Definition Audio)"));
}

#[test]
fn phase4_spatial_mic_soundboard_voiceprint_and_voice_fx_routes_are_wired() {
    let _guard = locked_root();

    let presets = dispatch(root(), "GET", "spatial/presets", "", b"");
    assert_eq!(presets.status, "200 OK", "{}", presets.body);
    assert!(body(&presets)["presets"].as_array().unwrap().len() >= 3);

    let spatial = dispatch(
        root(),
        "POST",
        "spatial/config",
        "",
        br#"{ "enabled": true, "mode": "native_71", "presetId": "cinema_71", "wetDry": 0.7 }"#,
    );
    assert_eq!(spatial.status, "200 OK", "{}", spatial.body);

    let mic = dispatch(root(), "GET", "mic/status", "", b"");
    assert_eq!(mic.status, "200 OK", "{}", mic.body);
    assert!(body(&mic).get("channelConflict").is_some());

    let mic_config = dispatch(
        root(),
        "POST",
        "mic/config",
        "",
        br#"{ "enabled": false, "denoiseLevel": "rnnoise", "noiseGateDb": -42, "gainDb": 2 }"#,
    );
    assert_eq!(mic_config.status, "200 OK", "{}", mic_config.body);

    let clip_file = root().join("phase4-sfx.wav");
    std::fs::write(&clip_file, b"RIFF").unwrap();
    let clip_body = json!({
        "name": "测试音效",
        "path": clip_file.to_string_lossy(),
        "monitorLocal": false,
        "sendToMic": false,
    })
    .to_string();
    let added = dispatch(
        root(),
        "POST",
        "soundboard/clips",
        "",
        clip_body.as_bytes(),
    );
    assert_eq!(added.status, "200 OK", "{}", added.body);
    let clip_id = body(&added)["clip"]["id"].as_str().unwrap().to_string();

    let play_body = json!({
        "clipId": clip_id,
        "monitorLocal": false,
        "sendToMic": false,
    })
    .to_string();
    let played = dispatch(
        root(),
        "POST",
        "soundboard/play",
        "",
        play_body.as_bytes(),
    );
    assert_eq!(played.status, "200 OK", "{}", played.body);
    let stopped = dispatch(root(), "POST", "soundboard/stop", "", b"{}");
    assert_eq!(stopped.status, "200 OK", "{}", stopped.body);

    let delete_path = format!("soundboard/clips/{clip_id}");
    let deleted = dispatch(root(), "DELETE", &delete_path, "", b"");
    assert_eq!(deleted.status, "200 OK", "{}", deleted.body);

    let prompt = dispatch(root(), "GET", "voiceprint/prompt", "", b"");
    assert_eq!(prompt.status, "200 OK", "{}", prompt.body);
    assert_eq!(body(&prompt)["sentences"].as_array().unwrap().len(), 3);

    let started = dispatch(
        root(),
        "POST",
        "voiceprint/enroll/start",
        "",
        br#"{ "simulated": true }"#,
    );
    assert_eq!(started.status, "200 OK", "{}", started.body);
    let finished = dispatch(
        root(),
        "POST",
        "voiceprint/enroll/finish",
        "",
        b"{}",
    );
    assert_eq!(finished.status, "200 OK", "{}", finished.body);
    assert_eq!(body(&finished)["enrolled"], true);

    let status = dispatch(root(), "GET", "voiceprint/status", "", b"");
    assert_eq!(status.status, "200 OK", "{}", status.body);
    assert_eq!(body(&status)["enrolled"], true);

    let vp_config = dispatch(
        root(),
        "POST",
        "voiceprint/config",
        "",
        br#"{ "enabled": true, "mode": "tse", "threshold": 0.6 }"#,
    );
    assert_eq!(vp_config.status, "200 OK", "{}", vp_config.body);

    let cleared = dispatch(root(), "DELETE", "voiceprint", "", b"");
    assert_eq!(cleared.status, "200 OK", "{}", cleared.body);
    assert_eq!(body(&cleared)["enrolled"], false);

    let fx_presets = dispatch(root(), "GET", "voice-fx/presets", "", b"");
    assert_eq!(fx_presets.status, "200 OK", "{}", fx_presets.body);
    assert!(body(&fx_presets)["presets"].as_array().unwrap().len() >= 7);

    let fx_config = dispatch(
        root(),
        "POST",
        "voice-fx/config",
        "",
        br#"{ "enabled": true, "preset": "robot", "pitchSemitones": 0, "formantShift": 0, "mix": 0.8, "monitorLocal": false }"#,
    );
    assert_eq!(fx_config.status, "200 OK", "{}", fx_config.body);
}
