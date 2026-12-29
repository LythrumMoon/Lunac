// mic_pipeline 单元测试（原 `mod tests` 内容，断言与原来完全一致）。

use super::*;

use std::path::{Path, PathBuf};
use serde_json::{json, Value};
use tuning_engine::voice_dsp::{
    cosine_similarity, extract_embedding, DenoiseLevel, MicDspChain, MicDspConfig, VoiceFxPreset,
    VoiceFxProcessor, VoiceprintGate, VoiceprintMode, VOICEPRINT_MIN_SNR_DB,
    VOICEPRINT_MIN_SPEECH_SECS,
};

fn temp_root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "lunac-mic-pipeline-{name}-{}-{}",
        std::process::id(),
        now_millis()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn channel_conflict_blocks_the_only_shared_cable() {
    let reason = detect_channel_conflict(
        true,
        "CABLE Input (VB-Audio Virtual Cable)",
        Some("CABLE Input (VB-Audio Virtual Cable)"),
        Some("CABLE Output (VB-Audio Virtual Cable)"),
        1,
    );
    assert!(reason.is_some());
    let text = reason.unwrap();
    assert!(text.contains("共用") || text.contains("VB-Cable"));
}

#[test]
fn second_cable_is_allowed() {
    assert!(detect_channel_conflict(
        true,
        "CABLE-B Input",
        Some("CABLE Input"),
        Some("CABLE Output"),
        2,
    )
    .is_none());
    assert!(detect_channel_conflict(false, "CABLE Input", None, None, 1).is_none());
    assert!(detect_channel_conflict(true, "Speakers", None, None, 2).is_none());
}

#[test]
fn spatial_presets_scan_cache_and_config_round_trips() {
    let root = temp_root("spatial");
    let hrir = hrir_dir(&root);
    std::fs::create_dir_all(&hrir).unwrap();
    std::fs::write(hrir.join("my-room.wav"), b"RIFF").unwrap();

    let presets = spatial_presets(&root);
    let list = presets["presets"].as_array().unwrap();
    assert!(list.iter().any(|item| item["id"] == "studio_near"));
    assert!(list.iter().any(|item| item["name"] == "my-room"));

    let value = set_spatial_config(
        &root,
        &json!({
            "enabled": true,
            "mode": "stereo_virtual",
            "presetId": "cinema_71",
            "wetDry": 0.6,
        }),
    )
    .unwrap();
    assert!((value["config"]["wetDry"].as_f64().unwrap() - 0.6).abs() < 1e-6);
    assert_eq!(load_spatial(&root).preset_id, "cinema_71");
    assert!(set_spatial_config(&root, &json!({ "wetDry": 1.5 })).is_err());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn soundboard_clips_add_list_and_delete() {
    let root = temp_root("soundboard");
    let clip_file = root.join("clap.wav");
    std::fs::write(&clip_file, b"RIFF").unwrap();
    let added = add_soundboard_clip(
        &root,
        &json!({
            "name": "掌声",
            "path": clip_file.to_string_lossy(),
            "hotkey": "Ctrl+1",
            "gainDb": -3.0,
            "monitorLocal": false,
            "sendToMic": true,
        }),
    )
    .unwrap();
    let id = added["clip"]["id"].as_str().unwrap().to_string();
    assert_eq!(soundboard_clips(&root)["clips"].as_array().unwrap().len(), 1);

    let deleted = delete_soundboard_clip(&root, &id).unwrap();
    assert_eq!(deleted["clips"].as_array().unwrap().len(), 0);
    assert!(delete_soundboard_clip(&root, &id).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn voiceprint_prompt_matches_the_three_sentence_spec() {
    let prompt = voiceprint_prompt();
    let sentences = prompt["sentences"].as_array().unwrap();
    assert_eq!(sentences.len(), 3);
    assert!(sentences[0]["text"].as_str().unwrap().contains("今天天气晴朗"));
    assert!(sentences[1]["text"].as_str().unwrap().contains("清晨四点十分"));
    assert!(sentences[2]["text"].as_str().unwrap().contains("注意！左边脚步声"));
    assert_eq!(prompt["qualityGate"]["minNetSpeechSecs"], 6.0);
    assert_eq!(prompt["qualityGate"]["minSnrDb"], 10.0);
    assert_eq!(prompt["minNetSpeechSecs"], 6.0);
    assert_eq!(prompt["minSnrDb"], 10.0);
}

#[test]
fn simulated_enrollment_round_trip() {
    let root = temp_root("voiceprint");
    let started = start_enroll(&root, &json!({ "simulated": true })).unwrap();
    assert_eq!(started["active"], true);
    assert_eq!(started["enrolling"], true);
    let finished = finish_enroll(&root, &json!({})).unwrap();
    assert_eq!(finished["enrolled"], true);
    assert!(finished["qualityScore"].as_f64().unwrap() > 0.5);
    assert!(finished["qualityScore"].as_f64().unwrap() <= 100.0);
    assert_eq!(finished["status"]["enrolling"], false);
    let status = voiceprint_status(&root);
    assert_eq!(status["enrolled"], true);
    assert_eq!(status["gateOpen"], true);
    assert!(load_voiceprint(&root).embedding.len() == tuning_engine::voice_dsp::VOICEPRINT_DIMS);

    let updated = set_voiceprint_config(
        &root,
        &json!({ "enabled": true, "mode": "tse", "threshold": 0.66, "monitorIsolation": false }),
    )
    .unwrap();
    assert_eq!(updated["config"]["mode"], "tse");

    let deleted = delete_voiceprint(&root);
    assert_eq!(deleted["enrolled"], false);
    assert!(load_voiceprint(&root).embedding.is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn voice_fx_config_validates_ranges_and_persists() {
    let root = temp_root("voice-fx");
    let value = set_voice_fx_config(
        &root,
        &json!({
            "enabled": true,
            "preset": "chipmunk",
            "pitchSemitones": 7.0,
            "formantShift": 0.4,
            "mix": 1.0,
            "monitorLocal": true,
        }),
    )
    .unwrap();
    assert_eq!(value["config"]["preset"], "chipmunk");
    assert!(load_voice_fx(&root).enabled);
    assert!(set_voice_fx_config(&root, &json!({ "preset": "nope" })).is_err());
    assert!(set_voice_fx_config(&root, &json!({ "pitchSemitones": 20.0 })).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn soundboard_mix_into_buffer_advances_and_is_finite() {
    let root = temp_root("soundboard-mix");
    {
        let mut state = lock_runtime();
        state.mix_pcm = vec![0.5, -0.5, 0.25];
        state.mix_pos = 0;
    }
    let mut out = [0.0_f32; 4];
    mix_soundboard_into(&root, &mut out, 0.0);
    assert!((out[0] - 0.5).abs() < 1e-6);
    assert!((out[1] + 0.5).abs() < 1e-6);
    assert!((out[2] - 0.25).abs() < 1e-6);
    assert!(out[3] == 0.0);
    assert!(lock_runtime().mix_pcm.is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn virtual_mic_outputs_exclude_global_cable_in_16ch() {
    let names: Vec<String> = vec![
        "CABLE In 16ch (VB-Audio Virtual Cable)".to_string(),
        "CABLE Input (VB-Audio Virtual Cable)".to_string(),
        "VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)".to_string(),
        "Speakers (Realtek Audio)".to_string(),
    ];
    let (available, excluded) = filter_virtual_mic_outputs(&names);
    assert!(available
        .iter()
        .all(|name| !name.contains("16ch") && !name.contains("In 16ch")));
    assert_eq!(excluded.len(), 1);
    assert!(excluded[0].contains("CABLE In 16ch"));
    assert!(available
        .iter()
        .any(|name| name == "CABLE Input (VB-Audio Virtual Cable)"));
    assert!(available
        .iter()
        .any(|name| name.starts_with("VoiceMeeter Input")));
    assert!(available.iter().all(|name| !name.contains("Speakers")));
    assert!(is_global_reserved_virtual_output(
        "CABLE In 16ch (VB-Audio Virtual Cable)"
    ));
    assert!(!is_global_reserved_virtual_output(
        "CABLE Input (VB-Audio Virtual Cable)"
    ));

    // 只有一条被全局输出占用的 16ch 虚拟麦时：没有可用虚拟麦，只能本地监听。
    let only_reserved = vec!["CABLE In 16ch (VB-Audio Virtual Cable)".to_string()];
    let (none_left, dropped) = filter_virtual_mic_outputs(&only_reserved);
    assert!(none_left.is_empty());
    assert_eq!(dropped.len(), 1);
    assert_eq!(
        VIRTUAL_OUTPUT_UNAVAILABLE_HINT,
        "未检测到独立虚拟麦，当前仅本地监听可用"
    );
}

#[test]
fn mic_config_drops_global_reserved_cable_in_16ch() {
    let root = temp_root("reserved-cable");
    let outcome = set_mic_config(
        &root,
        &json!({
            "enabled": false,
            "inputDevice": "麦克风 (USB Audio)",
            "virtualOutputDevice": "CABLE In 16ch (VB-Audio Virtual Cable)",
        }),
    );
    match outcome {
        MicConfigOutcome::Applied(value) => {
            assert_eq!(value["virtualOutputDevice"].as_str(), Some(""));
            assert!(value.get("virtualOutputAvailable").is_some());
            assert!(value["excludedVirtualOutputs"].is_array());
        }
        MicConfigOutcome::ChannelConflict(_) => panic!("关闭态不应报通道冲突"),
        MicConfigOutcome::Invalid(error) => panic!("保存失败：{error}"),
    }
    let saved = load_mic(&root);
    assert!(saved.virtual_output_device.is_empty());
    assert_eq!(saved.input_device, "麦克风 (USB Audio)");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn mic_pcm_pipeline_updates_realtime_levels() {
    let root = temp_root("pcm-levels");
    let sample_rate = 48_000_u32;
    let mut dsp = MicDspChain::new(
        MicDspConfig {
            denoise_level: DenoiseLevel::Off,
            noise_gate_db: -60.0,
            gain_db: 0.0,
        },
        sample_rate as f32,
    );
    let mut fx = VoiceFxProcessor::new(sample_rate as f32);
    let mut pcm: Vec<f32> = (0..4_800)
        .map(|index| {
            (index as f32 * 440.0 * std::f32::consts::TAU / sample_rate as f32).sin() * 0.5
        })
        .collect();
    let (in_db, out_db) =
        process_mic_pcm(&root, &mut pcm, &mut dsp, &mut fx, 0.0, PcmStageHook::None);
    assert!(in_db > -20.0 && in_db < 0.0, "input level {in_db}");
    assert!(out_db > -30.0, "output level {out_db}");
    assert!(pcm.iter().all(|sample| sample.is_finite()));

    publish_mic_levels(in_db, out_db, 12.5);
    let snapshot = telemetry_snapshot();
    assert!(snapshot.input_level_db > -20.0);
    assert!(snapshot.output_level_db > -30.0);
    assert!((snapshot.latency_ms - 12.5).abs() < 0.01);

    // 静音块必须让电平回到静音底（读数随真实 PCM 跳动，而不是常量）。
    let mut silence = vec![0.0_f32; 4_800];
    let (quiet_in, quiet_out) =
        process_mic_pcm(&root, &mut silence, &mut dsp, &mut fx, 0.0, PcmStageHook::None);
    assert!(quiet_in <= -59.0, "quiet input {quiet_in}");
    assert!(quiet_out <= -59.0, "quiet output {quiet_out}");

    reset_telemetry_idle();
    let idle = telemetry_snapshot();
    assert!(!idle.running);
    assert!((idle.latency_ms).abs() < 0.01);
    let _ = std::fs::remove_dir_all(&root);
}
