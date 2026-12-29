use super::*;

fn temp_root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "lunac-pet-voice-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn defaults_match_v1_and_clamp_out_of_range_values() {
    let config = PetVoiceConfig::default();
    assert!(config.enabled);
    assert_eq!(config.engine, ENGINE_GSV);
    assert_eq!(config.server_url, "http://127.0.0.1:9880");
    assert_eq!(config.sample_steps, 4);
    assert_eq!(config.text_lang, "all_zh");
    assert_eq!(config.speed, 1.0);
    assert_eq!(config.volume, 1.0);
    assert_eq!(config.num_steps, 8);
    assert_eq!(config.num_threads, 4);

    let parsed = parse(
        r#"{"enabled":false,"speed":9.5,"volume":-3,"numSteps":999,"numThreads":0,
            "referenceAudio":"  D:/a.wav  ","referenceText":"  你好  "}"#,
    );
    assert!(!parsed.enabled);
    assert_eq!(parsed.speed, SPEED_MAX);
    assert_eq!(parsed.volume, VOLUME_MIN);
    assert_eq!(parsed.num_steps, 32);
    // 0 / 负数 ⇒ 回落默认（v1 clampInt 口径）。
    assert_eq!(parsed.num_threads, THREADS_DEFAULT);
    assert_eq!(parsed.reference_audio, "D:/a.wav");
    assert_eq!(parsed.reference_text, "你好");
}

/// Batch 30：盘上遗留的旧仓库地址在 `normalize` 里迁移到新默认下载页，
/// 用户自己填的地址原样保留。
#[test]
fn legacy_github_url_is_migrated_and_custom_url_preserved() {
    let legacy = parse(r#"{"githubUrl":"https://github.com/LythrumMoon/lunac-plugins/releases"}"#);
    assert_eq!(legacy.github_url, default_github_url());
    // 末尾多一个斜杠 / 大小写差异的旧值同样迁移。
    let legacy_slash = parse(r#"{"githubUrl":"https://GitHub.com/LythrumMoon/lunac-plugins/releases/"}"#);
    assert_eq!(legacy_slash.github_url, default_github_url());

    let custom = parse(r#"{"githubUrl":"https://example.com/my/releases"}"#);
    assert_eq!(custom.github_url, "https://example.com/my/releases");
}

/// 拼一段最小可解 WAV：16bit 单声道，`samples` 按给定幅度填充。
fn wav16(sample_rate: u32, samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt 块长度
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // 单声道
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// 口型包络：每格 ~30ms、归一化到自身峰值、静音段为 0、坏数据返回空。
#[test]
fn mouth_envelope_is_per_step_rms_normalized_to_peak() {
    // 16kHz ⇒ 每格 480 个样本。
    let frames_per_step = 16_000 * MOUTH_STEP_MS as usize / 1000;
    assert_eq!(frames_per_step, 480);

    // 第 1 格满幅、第 2 格静音、第 3 格半幅。
    let mut samples = Vec::new();
    samples.extend(std::iter::repeat_n(32767i16, frames_per_step));
    samples.extend(std::iter::repeat_n(0i16, frames_per_step));
    samples.extend(std::iter::repeat_n(16384i16, frames_per_step));
    let envelope = mouth_envelope(&wav16(16_000, &samples));

    assert_eq!(envelope.len(), 3);
    assert!((envelope[0] - 1.0).abs() < 0.01, "满幅格应归一到 1: {envelope:?}");
    assert_eq!(envelope[1], 0.0, "静音格必须是 0");
    assert!(
        (envelope[2] - 0.5).abs() < 0.02,
        "半幅格应约为峰值的一半: {envelope:?}"
    );

    // 坏数据 / 空数据：一律空 Vec（调用方据此跳过口型，不出声照旧）。
    assert!(mouth_envelope(b"").is_empty());
    assert!(mouth_envelope(b"RIFFxxxxWAVE").is_empty());
    assert!(mouth_envelope(&wav16(16_000, &[])).is_empty());
}

/// 全静音：峰值 0 ⇒ 全 0（不做除零）。
#[test]
fn mouth_envelope_of_silence_is_all_zero() {
    let envelope = mouth_envelope(&wav16(8_000, &vec![0i16; 800]));
    assert!(!envelope.is_empty());
    assert!(envelope.iter().all(|v| *v == 0.0));
}

/// Slice X1：探测顺序必须优先命中无头 `runtime/gsv/gsv_server.exe`，
/// 而不是会弹第三方蓝白 GUI 的 `Start GAG.bat`；旧包（只有 bat）仍兜底命中。
#[test]
fn launcher_prefers_headless_gsv_server_over_gui_bat() {
    let root = temp_root("launcher-order");
    std::fs::write(root.join("Start GAG.bat"), "@echo off\n").unwrap();
    std::fs::create_dir_all(root.join("runtime").join("gsv")).unwrap();
    let server = root.join("runtime").join("gsv").join("gsv_server.exe");
    std::fs::write(&server, b"MZ").unwrap();
    assert_eq!(find_launcher(&root, 4), Some(server));

    // 根目录下的裸可执行文件同样优先于任何 bat。
    let bare = temp_root("launcher-bare");
    std::fs::write(bare.join("Start GAG.bat"), "@echo off\n").unwrap();
    let direct = bare.join("gsv_server.exe");
    std::fs::write(&direct, b"MZ").unwrap();
    assert_eq!(find_launcher(&bare, 4), Some(direct));

    // 老整合包（目录里一个 exe 都没有）：bat 兜底不能丢。
    let legacy = temp_root("launcher-legacy");
    std::fs::write(legacy.join("Start GAG.bat"), "@echo off\n").unwrap();
    assert_eq!(
        find_launcher(&legacy, 4),
        Some(legacy.join("Start GAG.bat"))
    );
}

#[test]
fn broken_json_falls_back_to_defaults() {        let parsed = parse("{not json");
    assert!(parsed.enabled);
    assert_eq!(parsed.speed, 1.0);
}

#[test]
fn save_and_load_round_trip() {
    let root = temp_root("round-trip");
    let config = PetVoiceConfig {
        enabled: false,
        speed: 1.4,
        volume: 0.35,
        reference_text: "这是参考音色".to_string(),
        ..Default::default()
    };
    save(&root, &config).unwrap();
    let loaded = load(&root);
    assert!(!loaded.enabled);
    assert_eq!(loaded.speed, 1.4);
    assert_eq!(loaded.volume, 0.35);
    assert_eq!(loaded.reference_text, "这是参考音色");
    assert!(
        config_path(&root).ends_with("config\\pet\\pet-voice.json")
            || config_path(&root).ends_with("config/pet/pet-voice.json")
    );
}

#[test]
fn gpt_sovits_status_checks_server_and_reference() {
    use std::net::TcpListener;
    let root = temp_root("gsv-status");
    // 默认引擎 = GPT-SoVITS；服务没起 ⇒ gsv_server_unreachable。
    let status: serde_json::Value = serde_json::from_str(&status_json(&root)).unwrap();
    assert_eq!(status["engine"], ENGINE_GSV);
    assert_eq!(status["reason"], "model_missing");
    assert_eq!(status["canSpeak"], false);

    let model = model_dir(&root, &load(&root));
    std::fs::create_dir_all(model.join("models")).unwrap();
    std::fs::write(model.join("Start.bat"), "@echo off\n").unwrap();
    std::fs::write(model.join("models").join("a.gguf"), b"gguf").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let audio = root.join("ref.wav");
    std::fs::write(&audio, b"RIFF").unwrap();
    let audio_json = audio.display().to_string().replace('\\', "\\\\");
    let patch = format!(
        r#"{{"serverUrl":"http://127.0.0.1:{port}","referenceAudio":"{audio_json}","referenceText":"参考文本"}}"#
    );
    let reply: serde_json::Value = serde_json::from_str(&set_json(&root, &patch)).unwrap();
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["status"]["modelFiles"], 1);
    // 探测现在走「缓存 + 后台刷新」（P2：不让 UI 线程等 300ms TCP）。刚保存完
    // 配置时缓存里还没有这个新 url，所以第一次读出来是「未连通」这个保守值 ——
    // 这正是非阻塞的代价。等后台线程探完再读一次，必须是 ready。
    // （`status_json` 自己也会触发刷新，所以两处都可以读。）
    let mut ready = reply["status"]["serverReady"].as_bool().unwrap_or(false);
    for _ in 0..200 {
        if ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        let status: serde_json::Value = serde_json::from_str(&status_json(&root)).unwrap();
        ready = status["serverReady"].as_bool().unwrap_or(false);
    }
    assert!(
        ready,
        "后台探测必须把「服务已起」这个结论刷进缓存（最多等 4 秒）"
    );
    let status: serde_json::Value = serde_json::from_str(&status_json(&root)).unwrap();
    assert_eq!(status["reason"], "ready");
    assert_eq!(status["canSpeak"], true);
    drop(listener);
}

#[test]
fn gsv_request_uses_expected_payload_and_accepts_wav() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel::<String>();
    let handle = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8192];
        let n = socket.read(&mut buf).unwrap_or(0);
        let request = String::from_utf8_lossy(&buf[..n]).to_string();
        let _ = tx.send(request);
        let mut wav = b"RIFF".to_vec();
        wav.extend_from_slice(&[0u8; 40]);
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            wav.len()
        );
        let _ = socket.write_all(head.as_bytes());
        let _ = socket.write_all(&wav);
    });

    let config = PetVoiceConfig {
        server_url: format!("http://127.0.0.1:{port}"),
        reference_audio: "D:/ref.wav".to_string(),
        reference_text: "参考文本".to_string(),
        ..Default::default()
    };
    let bytes = synthesize_wav(&config, "你好").unwrap();
    assert!(bytes.starts_with(b"RIFF"));
    let request = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(request.contains("/tts"), "{request}");
    assert!(request.contains("\"text\":\"你好\""), "{request}");
    assert!(request.contains("\"sample_steps\":4"), "{request}");
    assert!(request.contains("\"ref_audio_path\":\"D:/ref.wav\""), "{request}");
    assert!(request.contains("\"prompt_text\":\"参考文本\""), "{request}");
    handle.join().unwrap();
}

/// Slice Z1：ZipVoice-Distill (INT8) 引擎往返 + 资产体检。
///
/// 无头 CLI 按需合成 ⇒ `serverReady` 跟 `assetsReady` 走，没有常驻服务那一步。
#[test]
fn zipvoice_engine_round_trips_and_detects_assets() {
    let root = temp_root("zipvoice-engine");
    // ① 引擎名往返：写入 `zipvoice` 后状态与落盘值都还是 `zipvoice`。
    let reply: serde_json::Value =
        serde_json::from_str(&set_json(&root, r#"{"engine":"zipvoice"}"#)).unwrap();
    assert_eq!(reply["ok"], true, "{}", reply["error"]);
    assert_eq!(reply["status"]["engine"], ENGINE_ZIPVOICE);
    assert_eq!(load(&root).engine, ENGINE_ZIPVOICE, "落盘值不被归一到 gsv");
    // 旧面板的 `gpt-sovits` 与 `gpt_sovits` 仍然归一到 GPT-SoVITS。
    assert_eq!(parse(r#"{"engine":"gpt-sovits"}"#).engine, ENGINE_GSV);

    // ② 没有任何资产 ⇒ model_missing，不能说话。
    let status: serde_json::Value = serde_json::from_str(&status_json(&root)).unwrap();
    assert_eq!(status["reason"], "model_missing");
    assert_eq!(status["assetsReady"], false);
    assert_eq!(status["canSpeak"], false);

    // ③ 补齐五个资产 + 参考音频/文本 ⇒ 全绿（serverReady 直接跟 assetsReady 走）。
    let zv = zipvoice_dir(&root, &load(&root));
    std::fs::create_dir_all(&zv).unwrap();
    for name in [
        "sherpa-onnx-offline-tts.exe",
        "text_encoder_int8.onnx",
        "fm_decoder_int8.onnx",
        "vocos_24khz.onnx",
        "tokens.txt",
    ] {
        std::fs::write(zv.join(name), b"stub").unwrap();
    }
    let assets = detect_zipvoice_assets(&zv);
    assert!(assets.is_ready(), "五个资产应全部识别：{assets:?}");
    assert!(
        assets.encoder.as_ref().is_some_and(|p| p.ends_with("text_encoder_int8.onnx")),
        "encoder 优先 int8：{:?}",
        assets.encoder
    );
    assert!(
        assets.decoder.as_ref().is_some_and(|p| p.ends_with("fm_decoder_int8.onnx")),
        "decoder 优先 int8：{:?}",
        assets.decoder
    );

    let ref_wav = root.join("ref.wav");
    std::fs::write(&ref_wav, b"RIFF").unwrap();
    let patch = serde_json::json!({
        "engine": "zipvoice",
        "referenceAudio": ref_wav.display().to_string(),
        "referenceText": "你好呀",
    })
    .to_string();
    let reply: serde_json::Value = serde_json::from_str(&set_json(&root, &patch)).unwrap();
    assert_eq!(reply["ok"], true, "{}", reply["error"]);
    let status = &reply["status"];
    assert_eq!(status["engine"], ENGINE_ZIPVOICE);
    assert_eq!(status["assetsReady"], true);
    assert_eq!(status["serverReady"], true);
    assert_eq!(status["reason"], "ready");
    assert_eq!(status["canSpeak"], true);
    assert_eq!(
        status["modelDir"],
        zv.display().to_string(),
        "资产目录应指向 zipvoice_dir"
    );
}

/// 块 ⑤：`stop_speaking()` 幂等、非阻塞、绝不 panic —— 什么都没在播时连调多次也照常返回；
/// 每调一次都把播放代际推进一格（还在合成的那一轮因此会在出声前放弃）。
#[test]
fn stop_speaking_is_idempotent_and_advances_generation() {
    use std::sync::atomic::Ordering;
    let generation = || super::control::SPEAK_GENERATION.load(Ordering::SeqCst);
    let before = generation();
    stop_speaking();
    stop_speaking();
    stop_speaking();
    let after = generation();
    assert!(after >= before + 3, "代际号必须单调递增：{before} -> {after}");
    assert!(
        super::control::superseded(before),
        "旧 token 必须被判定为已抢占"
    );
}
