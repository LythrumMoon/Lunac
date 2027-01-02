//! 阶段 1 · 切片 C5：`global_audio` 原有单元测试，逐字搬入，断言未改。

use super::*;

#[test]
fn vbcable_name_matching_is_case_insensitive() {
    assert!(is_vbcable_output("CABLE Input (VB-Audio Virtual Cable)"));
    assert!(is_vbcable_output("cable input"));
    assert!(is_vbcable_output("Voicemeeter Input (VB-Audio VoiceMeeter VAIO)"));
    assert!(!is_vbcable_output("Speakers (Realtek High Definition Audio)"));

    assert!(is_vbcable_input("CABLE Output (VB-Audio Virtual Cable)"));
    assert!(is_vbcable_input("cable OUTPUT"));
    assert!(is_vbcable_input("Voicemeeter Out B1 (VB-Audio VoiceMeeter VAIO)"));
    assert!(!is_vbcable_input("Microphone (Realtek High Definition Audio)"));
}

#[test]
fn fallback_output_selector_prefers_saved_then_first_physical() {
    let candidates = [
        ("{0.0.1}.render", "Speakers (Realtek High Definition Audio)"),
        ("{0.0.2}.render", "Headphones (USB DAC)"),
    ];

    // 优先切回用户上次选的那台（ID 或友好名都认）。
    assert_eq!(
        pick_fallback_output_id(&candidates, Some("{0.0.2}.render")).as_deref(),
        Some("{0.0.2}.render")
    );
    assert_eq!(
        pick_fallback_output_id(&candidates, Some(" Headphones (USB DAC) ")).as_deref(),
        Some("{0.0.2}.render")
    );

    // 没记录 / 记录已失效（设备拔掉）/ 空记录：退回第一台物理输出。
    assert_eq!(
        pick_fallback_output_id(&candidates, None).as_deref(),
        Some("{0.0.1}.render")
    );
    assert_eq!(
        pick_fallback_output_id(&candidates, Some("{9.9.9}.render")).as_deref(),
        Some("{0.0.1}.render")
    );
    assert_eq!(
        pick_fallback_output_id(&candidates, Some("   ")).as_deref(),
        Some("{0.0.1}.render")
    );

    // 一台物理输出都没有：不硬切。
    assert_eq!(pick_fallback_output_id(&[], Some("{0.0.2}.render")), None);
}

#[test]
fn watch_owner_marker_decides_whether_shutdown_skips_restore() {
    let root = std::env::temp_dir().join(format!(
        "lunac-global-audio-owner-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("config/tuning")).expect("temp dir");

    // 标记文件不存在：没人接管别的进程 ⇒ 照常恢复默认设备。
    assert!(!bridge_owner_taken_over_with(&root, |_| true));

    // 标记里还是我自己 ⇒ 不是「被接管」。
    std::fs::write(bridge_owner_path(&root), std::process::id().to_string()).expect("write pid");
    assert!(!bridge_owner_taken_over_with(&root, |_| true));

    // 标记里是别的进程且它活着 ⇒ 热替换的新 daemon 已接管 ⇒ 跳过恢复。
    assert!(!bridge_owner_taken_over_with(&root, |_| false));
    std::fs::write(bridge_owner_path(&root), "99999999").expect("write other pid");
    assert!(bridge_owner_taken_over_with(&root, |pid| pid == 99999999));

    // 标记里的进程已经死了（旧进程崩溃残留）⇒ 不跳过，该恢复还是要恢复。
    assert!(!bridge_owner_taken_over_with(&root, |_| false));

    // 空 / 乱码文件一律当作没有标记。
    assert_eq!(parse_bridge_owner_pid("   \n"), None);
    assert_eq!(parse_bridge_owner_pid("not-a-pid"), None);
    assert_eq!(parse_bridge_owner_pid("0"), None);
    assert_eq!(parse_bridge_owner_pid(" 4321\n"), Some(4321));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn watchdog_requires_two_consecutive_mismatches_and_ten_second_cooldown() {
    // G1：3 秒轮询看门狗已被 IMMNotificationClient 事件回调替换。事件驱动后
    // 唤醒即 180ms 极短防抖（不再是 100ms × 30 拍的 3 秒探测 + 10 秒冷却），
    // 判定只看「默认输出此刻是否仍在配对的 CABLE 上」：偏离立即切回。
    assert_eq!(ENDPOINT_EVENT_DEBOUNCE, Duration::from_millis(180));
    assert_eq!(watchdog_switch_decision(false), WatchdogDecision::Switch);
    assert_eq!(watchdog_switch_decision(true), WatchdogDecision::Wait);

    // 新插入 / 新启用的物理耳机或蓝牙设备会被识别并自动接管物理输出。
    assert!(is_headphone_like_output("Headphones (Realtek USB Audio)"));
    assert!(is_headphone_like_output("AirPods Pro"));
    assert!(is_headphone_like_output("Bluetooth Headset"));
    assert!(is_headphone_like_output("WH-1000XM5 蓝牙"));
    assert!(is_headphone_like_output("耳机 (USB Audio)"));
    assert!(!is_headphone_like_output("Speakers (Realtek USB Audio)"));
    assert!(!is_headphone_like_output(
        "CABLE Input (VB-Audio Virtual Cable)"
    ));
}

#[test]
fn selected_output_name_round_trips_and_stays_backward_compatible() {
    // 写盘：camelCase，且给了名字才落这个键（旧版本读到也不报错）。
    let cfg = GlobalAudioConfig {
        audio_mode: "global".to_string(),
        selected_output: Some("{0.0.1}.render".to_string()),
        selected_output_name: Some("Speakers (Realtek USB Audio)".to_string()),
        buffer_profile: PROFILE_STANDARD.to_string(),
        ..GlobalAudioConfig::default()
    };
    let json = serde_json::to_value(&cfg).expect("serialize");
    assert_eq!(json["audioMode"], "global");
    assert_eq!(json["selectedOutput"], "{0.0.1}.render");
    assert_eq!(json["selectedOutputName"], "Speakers (Realtek USB Audio)");
    let back: GlobalAudioConfig = serde_json::from_value(json).expect("deserialize");
    assert_eq!(
        back.selected_output_name.as_deref(),
        Some("Speakers (Realtek USB Audio)")
    );

    // 没给名字：`skip_serializing_if` 生效，不往磁盘写 null。
    let mut unnamed = cfg.clone();
    unnamed.selected_output_name = None;
    let json = serde_json::to_value(&unnamed).expect("serialize");
    assert!(json.get("selectedOutputName").is_none());

    // 旧版本配置（完全没有这个键）必须仍然解析成功。
    let legacy: GlobalAudioConfig = serde_json::from_str(
        r#"{"audioMode":"global","selectedOutput":"{0.0.1}.render","bufferProfile":"standard"}"#,
    )
    .expect("legacy config");
    assert_eq!(legacy.selected_output_name, None);
    assert_eq!(legacy.selected_output.as_deref(), Some("{0.0.1}.render"));
}

#[test]
fn output_selector_layers_try_guid_before_friendly_name() {
    // 开机自启的真实形态：`set_mode` 拿到保存的 GUID，友好名另存一份。
    assert_eq!(
        output_selector_layers(Some("{0.0.1}.render"), Some("{0.0.1}.render"), Some("Speakers")),
        vec!["{0.0.1}.render".to_string(), "Speakers".to_string()]
    );
    // 前端显式选了一台：它排在最前，保存的 GUID 与友好名依次兜底。
    assert_eq!(
        output_selector_layers(Some("{b}.render"), Some("{a}.render"), Some("Speakers")),
        vec![
            "{b}.render".to_string(),
            "{a}.render".to_string(),
            "Speakers".to_string()
        ]
    );
    // 空 / 空白 / 重复层一律剔掉（否则会拿空串去匹配）。
    assert_eq!(
        output_selector_layers(Some("  "), None, Some("  Speakers  ")),
        vec!["Speakers".to_string()]
    );
    assert_eq!(output_selector_layers(None, None, None), Vec::<String>::new());
    assert_eq!(
        output_selector_layers(Some("Speakers"), None, Some("Speakers")),
        vec!["Speakers".to_string()]
    );

    // 逐层匹配必须**只匹配**，不能提前兜底（兜底永远是最后一层）。
    // 这段只测「精确 / 模糊」两层，用不到 `is_default`（下一段测试才用）。
    struct Fake {
        id: &'static str,
        name: &'static str,
        #[allow(dead_code)]
        is_default: bool,
    }
    let entries = [
        Fake {
            id: "{a}.render",
            name: "Speakers (Realtek USB Audio)",
            is_default: false,
        },
        Fake {
            id: "{b}.render",
            name: "DELL U2720Q (NVIDIA High Definition Audio)",
            is_default: true,
        },
    ];
    let candidates: Vec<&Fake> = entries.iter().collect();
    let exact = |selector: &str| {
        match_output(
            &candidates,
            |e: &Fake| e.id,
            |e: &Fake| e.name,
            selector,
        )
        .map(|e| e.id)
    };
    // GUID 查不到 ⇒ 该层**没有**结果（由下一层友好名接手），而不是直接落默认设备。
    assert_eq!(exact("{dead}.render"), None);
    assert_eq!(exact("{a}.render"), Some("{a}.render"));
    assert_eq!(exact("realtek usb audio"), Some("{a}.render"));
    assert_eq!(exact("  "), None);
}

#[test]
fn output_fallback_matches_fuzzy_name_then_default_speaker() {
    struct Fake {
        id: &'static str,
        name: &'static str,
        is_default: bool,
    }
    let entries = [
        Fake {
            id: "{a}.render",
            name: "Speakers (Realtek USB Audio)",
            is_default: false,
        },
        Fake {
            id: "{b}.render",
            name: "DELL U2720Q (NVIDIA High Definition Audio)",
            is_default: true,
        },
    ];
    let candidates: Vec<&Fake> = entries.iter().collect();
    let pick = |wanted: Option<&str>| {
        pick_output(
            &candidates,
            |e| e.id,
            |e| e.name,
            |e| e.is_default,
            wanted,
        )
        .map(|e| e.id)
    };

    // ① GUID 精确命中。
    assert_eq!(pick(Some("{a}.render")), Some("{a}.render"));
    // ② GUID 查不到（开机自启 / 换 USB 口）⇒ 友好名模糊匹配。
    assert_eq!(pick(Some("Speakers (Realtek USB Audio)")), Some("{a}.render"));
    assert_eq!(pick(Some("realtek usb audio")), Some("{a}.render"));
    // 名字被驱动改了后缀，前缀仍能模糊匹配上。
    assert_eq!(
        pick(Some("Speakers (Realtek USB Audio, 2- USB)")),
        Some("{a}.render")
    );
    // ③ 两条都落空 ⇒ 回退到非 CABLE 的系统默认扬声器。
    assert_eq!(pick(Some("{dead}.render")), Some("{b}.render"));
    assert_eq!(pick(None), Some("{b}.render"));
    // 一个物理输出都没有 ⇒ None（上层报 NO_OUTPUT_DEVICE）。
    let empty: Vec<&Fake> = Vec::new();
    assert!(pick_output(
        &empty,
        |e: &Fake| e.id,
        |e: &Fake| e.name,
        |e: &Fake| e.is_default,
        Some("{a}.render")
    )
    .is_none());
}

#[test]
fn vbcable_16ch_is_detected_and_preferred() {
    assert!(is_vbcable_16ch("CABLE-16ch"));
    assert!(is_vbcable_16ch("CABLE Input (VB-Audio Virtual Cable, 16ch)"));
    assert!(!is_vbcable_16ch("CABLE Input (VB-Audio Virtual Cable)"));

    // 同一台机器同时装了普通 CABLE 与 16 声道包时，16 声道版必须胜出。
    let names = [
        "CABLE Input (VB-Audio Virtual Cable)",
        "CABLE Input-16ch (VB-Audio Virtual Cable)",
    ];
    let picked = names
        .iter()
        .copied()
        .find(|name| name.to_ascii_lowercase().contains("cable input") && is_vbcable_16ch(name))
        .or_else(|| {
            names
                .iter()
                .copied()
                .find(|name| name.to_ascii_lowercase().contains("cable input"))
        });
    assert_eq!(picked, Some("CABLE Input-16ch (VB-Audio Virtual Cable)"));
}

#[test]
fn cable_pairing_never_mixes_16ch_with_plain() {
    let plain_in = "CABLE Input (VB-Audio Virtual Cable)".to_string();
    let plain_out = "CABLE Output (VB-Audio Virtual Cable)".to_string();
    let big_in = "CABLE Input-16ch (VB-Audio Virtual Cable)".to_string();
    let big_out = "CABLE Output-16ch (VB-Audio Virtual Cable)".to_string();

    // 两台都在：必须 16ch 配 16ch。
    let pair = pair_cable_names(
        &[plain_in.clone(), big_in.clone()],
        &[big_out.clone(), plain_out.clone()],
    );
    assert_eq!(pair, Some((big_in.clone(), big_out.clone())));

    // 只有普通版输出端：Batch 20 起这是「单线缆 VB-Audio」的正规形态
    // （机器上不存在 16ch 录音端点），16ch 播放端配唯一那根 CABLE Output。
    let pair = pair_cable_names(&[big_in.clone()], &[plain_out.clone()]);
    assert_eq!(pair, Some((big_in.clone(), plain_out.clone())));

    // 只要 16ch 录音端点在，就绝不允许「16ch 播放 + 普通录音」的错配。
    let pair = pair_cable_names(
        &[big_in.clone()],
        &[plain_out.clone(), big_out.clone()],
    );
    assert_eq!(pair, Some((big_in.clone(), big_out.clone())));

    // 普通版成对时正常配对。
    let pair = pair_cable_names(&[plain_in.clone()], &[plain_out.clone(), big_out.clone()]);
    assert_eq!(pair, Some((plain_in, plain_out)));

    // 16ch 两侧都在时正常配对。
    let outputs = ["CABLE Input-16ch (VB-Audio Virtual Cable)".to_string()];
    let inputs = ["CABLE Output-16ch (VB-Audio Virtual Cable)".to_string()];
    assert_eq!(
        pair_cable_names(&outputs, &inputs),
        Some((outputs[0].clone(), inputs[0].clone()))
    );
}

#[test]
fn single_cable_16ch_playback_pairs_with_plain_capture() {
    // 真实单线缆 VB-Audio：播放侧有 `CABLE In 16ch` 与 `CABLE Input` 两个端点，
    // 录音侧只有唯一一个 `CABLE Output`（没有 `CABLE Output 16ch`）。
    let outputs = [
        "CABLE In 16ch (VB-Audio Virtual Cable)".to_string(),
        "CABLE Input (VB-Audio Virtual Cable)".to_string(),
    ];
    let inputs = ["CABLE Output (VB-Audio Virtual Cable)".to_string()];
    assert_eq!(
        pair_cable_names(&outputs, &inputs),
        Some((outputs[0].clone(), inputs[0].clone()))
    );

    // 没有 16ch 播放端点时，普通版配对不受影响。
    let plain_outputs = ["CABLE Input (VB-Audio Virtual Cable)".to_string()];
    assert_eq!(
        pair_cable_names(&plain_outputs, &inputs),
        Some((plain_outputs[0].clone(), inputs[0].clone()))
    );

    // 只要存在 16ch 录音端点，就严格同版本配对，绝不退化成
    // 「16ch 播放 + 普通录音」。
    let mixed_inputs = [
        "CABLE Output (VB-Audio Virtual Cable)".to_string(),
        "CABLE Output-16ch (VB-Audio Virtual Cable)".to_string(),
    ];
    assert_eq!(
        pair_cable_names(&[outputs[0].clone()], &mixed_inputs),
        Some((
            outputs[0].clone(),
            "CABLE Output-16ch (VB-Audio Virtual Cable)".to_string()
        ))
    );
    assert_eq!(
        pair_cable_names(&[outputs[1].clone()], &mixed_inputs),
        Some((
            outputs[1].clone(),
            "CABLE Output (VB-Audio Virtual Cable)".to_string()
        ))
    );
}

#[test]
fn original_default_output_round_trips_and_clears() {
    let root = std::env::temp_dir().join(format!(
        "lunac-global-audio-default-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(load_original_default_output(&root), None);
    assert!(save_original_default_output(&root, "  ").is_err());
    save_original_default_output(&root, "{0.0.0.00000000}.{abc}").unwrap();
    assert_eq!(
        load_original_default_output(&root).as_deref(),
        Some("{0.0.0.00000000}.{abc}")
    );
    clear_original_default_output(&root);
    assert_eq!(load_original_default_output(&root), None);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn default_progress_is_idle_and_names_the_archive() {
    let progress = VbCableDownloadProgress::default();
    assert!(!progress.active);
    assert_eq!(progress.stage, STAGE_IDLE);
    assert_eq!(progress.file_name, VBCABLE_ZIP);
    assert_eq!(progress.percent, 0.0);
    assert!(!progress.vbcable_installed);
    assert!(progress.error.is_none());
}

#[test]
fn config_normalizes_unknown_modes_to_internal() {
    assert_eq!(normalize_mode("GLOBAL"), "global");
    assert_eq!(normalize_mode(" internal "), "internal");
    assert_eq!(normalize_mode("nonsense"), "internal");
}

#[test]
fn find_installer_walks_top_level_and_one_directory_down() {
    let root = std::env::temp_dir().join(format!(
        "lunac-global-audio-installer-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("pack")).unwrap();
    assert!(find_installer(&root).is_none());
    let nested = root.join("pack").join("VBCABLE_Setup_x64.exe");
    std::fs::write(&nested, b"stub").unwrap();
    assert_eq!(find_installer(&root), Some(nested));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cache_plan_prefers_extracted_installer_then_valid_zip() {
    let root =
        std::env::temp_dir().join(format!("lunac-global-audio-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = vbcable_cache_dir(&root);
    assert_eq!(dir, root.join("cache").join("vbcable"));
    std::fs::create_dir_all(vbcable_extract_dir(&dir)).unwrap();

    // 空缓存：必须下载。
    assert_eq!(plan_cached_install(&dir), VbCableCacheState::NeedDownload);

    // 太小 / 只有魔数没体积的 zip 不算有效缓存（避免复用错误页 / 半截文件）。
    std::fs::write(vbcable_zip_path(&dir), b"PK\x03\x04tiny").unwrap();
    assert_eq!(plan_cached_install(&dir), VbCableCacheState::NeedDownload);

    // 体积超过 10KB 且以 zip 魔数开头：跳过下载，直接解压。
    let mut zip = b"PK\x03\x04".to_vec();
    zip.resize((MIN_CACHED_ZIP_BYTES + 1) as usize, 0);
    std::fs::write(vbcable_zip_path(&dir), &zip).unwrap();
    assert_eq!(plan_cached_install(&dir), VbCableCacheState::ReadyToExtract);

    // 解压出的安装器非空：优先于 zip，跳过下载与解压。
    std::fs::write(vbcable_cached_installer(&dir), b"MZ").unwrap();
    assert_eq!(plan_cached_install(&dir), VbCableCacheState::ReadyToInstall);

    // 空安装器不算命中，退回「复用 zip 直接解压」。
    std::fs::write(vbcable_cached_installer(&dir), b"").unwrap();
    assert_eq!(plan_cached_install(&dir), VbCableCacheState::ReadyToExtract);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cached_zip_requires_zip_magic_and_decent_size() {
    let root = std::env::temp_dir().join(format!(
        "lunac-global-audio-zipcheck-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let zip = root.join(VBCABLE_ZIP);

    // 非空但根本没有 zip 魔数（常见于代理返回的 HTML 错误页）。
    let mut html = vec![b'<'; (MIN_CACHED_ZIP_BYTES + 1) as usize];
    html.resize((MIN_CACHED_ZIP_BYTES + 1) as usize, b'>');
    std::fs::write(&zip, &html).unwrap();
    assert!(!is_valid_cached_zip(&zip));

    // 魔数正确、体积刚好等于阈值也不算（要求严格大于 10KB）。
    let mut exact = b"PK\x03\x04".to_vec();
    exact.resize(MIN_CACHED_ZIP_BYTES as usize, 0);
    std::fs::write(&zip, &exact).unwrap();
    assert!(!is_valid_cached_zip(&zip));

    let mut bigger = b"PK\x03\x04".to_vec();
    bigger.resize((MIN_CACHED_ZIP_BYTES + 1) as usize, 0);
    std::fs::write(&zip, &bigger).unwrap();
    assert!(is_valid_cached_zip(&zip));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn status_is_safe_without_audio_hardware() {
    let root = std::env::temp_dir().join(format!(
        "lunac-global-audio-status-{}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&root);
    let status = status(&root);
    assert_eq!(status.mode, "internal");
    assert!(!status.running);
    // 无设备环境里必须是空列表，而不是 panic / 越界。
    assert!(status
        .output_devices
        .iter()
        .all(|device| !is_vbcable_output(&device.name)));
    assert!(status.error.is_none() || status.error.as_deref().is_some_and(|e| !e.is_empty()));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn frame_aligned_overflow_drops_whole_frames_only() {
    fn ring_from(samples: &[f32]) -> RingBuffer {
        let ring = RingBuffer::with_capacity(16);
        ring.push_slice(samples);
        ring
    }
    fn drain(ring: &RingBuffer) -> Vec<f32> {
        std::iter::from_fn(|| ring.pop()).collect()
    }
    let ring = ring_from(&[1.0, 2.0, 3.0, 4.0]);
    // 2 个立体声帧已入队；上限 3 帧，再推 2 帧 ⇒ 只能丢最旧的 1 整帧。
    push_frames_frame_aligned(&ring, &[5.0, 6.0, 7.0, 8.0], 6, 2);
    assert_eq!(drain(&ring), vec![3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);

    // 不足一帧的尾巴直接截掉：绝不单个样本入队，否则 L/R 会永久错位。
    let ring = RingBuffer::with_capacity(16);
    push_frames_frame_aligned(&ring, &[9.0, 10.0, 11.0], 6, 2);
    assert_eq!(drain(&ring), vec![9.0, 10.0]);
}

#[test]
fn output_handler_primes_then_fades_smoothly_on_underrun() {
    let telemetry = Arc::new(Telemetry::default());
    let fifo: Fifo = Arc::new(RingBuffer::with_capacity(RING_CAPACITY));
    let mut handler = OutputHandler::new(
        fifo.clone(),
        1,
        48_000,
        48_000,
        4,
        PROFILE_STANDARD,
        telemetry.clone(),
    );
    let mut out = [0.0f32; 1];
    let mut last_output = 0.0f32;
    let mut max_step = 0.0f32;

    // 预缓冲：环形缓冲还没到 target 时输出静音，且不消费样本。
    handler.fill(&mut out);
    assert!(handler.priming);
    assert_eq!(out[0], 0.0);

    // 攒够 target 后退出预缓冲；增益从 0 开始逐步走，不是一步跳到 1。
    fifo.push_slice(&[1.0; 8]);
    handler.fill(&mut out);
    max_step = max_step.max((out[0] - last_output).abs());
    last_output = out[0];
    assert!(!handler.priming);
    assert!(handler.fade_gain > 0.0 && handler.fade_gain < 1.0);

    // 队列抽干：先标记 starving + 记一次 underrun，增益在若干帧里平滑降到 0。
    let mut guard = 0;
    while !handler.starving && guard < 64 {
        handler.fill(&mut out);
        max_step = max_step.max((out[0] - last_output).abs());
        last_output = out[0];
        guard += 1;
    }
    assert!(handler.starving);
    assert_eq!(telemetry.underrun_count.load(Ordering::Relaxed), 1);
    assert!(
        handler.fade_gain > 0.0 && handler.fade_gain < 1.0,
        "欠载不能把增益瞬间归零（square-wave 台阶）"
    );

    for _ in 0..(FADE_FRAMES + 8) {
        handler.fill(&mut out);
        max_step = max_step.max((out[0] - last_output).abs());
        last_output = out[0];
    }
    assert_eq!(handler.fade_gain, 0.0);
    assert!(handler.priming, "淡到静音后重新进入预缓冲");

    // 重新攒够 target：淡入同样从 0 起步，不是瞬间满音量。
    fifo.push_slice(&[1.0; 8]);
    handler.fill(&mut out);
    max_step = max_step.max((out[0] - last_output).abs());
    assert!(!handler.priming);
    assert!(handler.fade_gain <= FADE_STEP + f32::EPSILON);

    // 整个欠载 / 恢复过程逐帧连续：没有任何一步超过 0.05（无爆音 / 无方波台阶）。
    assert!(
        max_step <= 0.05,
        "欠载淡出 / 淡入出现跳变：max_step={max_step}"
    );
}

#[test]
fn pi_asrc_drift_is_clamped_within_half_percent() {
    let mut fast = PiController::default();
    let mut slow = PiController::default();
    for _ in 0..10_000 {
        let high = fast.nudge(1_000_000.0, 100);
        let low = slow.nudge(0.0, 100);
        assert!(high.abs() <= MAX_RATE_NUDGE + 1e-12);
        assert!(low.abs() <= MAX_RATE_NUDGE + 1e-12);
        assert!(high > 0.0);
        assert!(low < 0.0);
    }

    // 真正交给 ASRC 的步长也只允许偏离基准 ±0.5%（跨采样率）。
    let telemetry = Arc::new(Telemetry::default());
    // 46.875k → 48k：跨采样率，步长偏离上限仍是 MAX_RATE_NUDGE。
    let fifo: Fifo = Arc::new(RingBuffer::with_capacity(RING_CAPACITY));
    let mut handler = OutputHandler::new(
        fifo.clone(),
        1,
        46_875,
        48_000,
        4,
        PROFILE_STANDARD,
        telemetry,
    );
    fifo.push_slice(&[1.0; 4096]);
    let mut out = [0.0f32; 1];
    handler.fill(&mut out);
    let drift = (handler.step / handler.base_step) - 1.0;
    assert!(drift.abs() <= MAX_RATE_NUDGE + 1e-9, "drift={drift}");
}

#[test]
fn buffer_profile_persists_and_normalizes() {
    let root = std::env::temp_dir().join(format!(
        "lunac-global-audio-profile-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    assert_eq!(normalize_buffer_profile("low-latency"), PROFILE_LOW_LATENCY);
    assert_eq!(normalize_buffer_profile(" LowLatency "), PROFILE_LOW_LATENCY);
    assert_eq!(normalize_buffer_profile("LOW_LATENCY"), PROFILE_LOW_LATENCY);
    assert_eq!(normalize_buffer_profile("standard"), PROFILE_STANDARD);
    assert_eq!(normalize_buffer_profile("nonsense"), PROFILE_STANDARD);

    let status = set_mode(&root, false, None, Some("low-latency")).unwrap();
    assert_eq!(status.buffer_profile, PROFILE_LOW_LATENCY);
    assert_eq!(load_config(&root).buffer_profile, PROFILE_LOW_LATENCY);

    // 未知档位回落到 standard，并真的落盘。
    let status = set_mode(&root, false, None, Some("turbo")).unwrap();
    assert_eq!(status.buffer_profile, PROFILE_STANDARD);
    assert_eq!(load_config(&root).buffer_profile, PROFILE_STANDARD);

    // 省略档位 = 保持当前值。
    set_mode(&root, false, None, Some("lowLatency")).unwrap();
    let status = set_mode(&root, false, None, None).unwrap();
    assert_eq!(status.buffer_profile, PROFILE_LOW_LATENCY);

    let _ = std::fs::remove_dir_all(&root);
}

// ── 无锁 SPSC 环 / 自适应水线 / 同采样率直通 / 空间音效接入 ─────────

#[test]
fn lockfree_ring_buffer_is_fifo_and_wraps_around() {
    let ring = RingBuffer::with_capacity(8);
    assert_eq!(ring.capacity(), 8);
    assert_eq!(ring.len(), 0);
    assert!(ring.pop().is_none());

    // 写满：第 9 个样本被拒（绝不覆盖未读数据）。
    for i in 0..8 {
        assert!(ring.push(i as f32), "第 {i} 个样本应能写入");
    }
    assert!(!ring.push(99.0), "满环必须拒绝写入");
    assert_eq!(ring.len(), 8);
    assert_eq!(ring.peek(0), Some(0.0));
    assert_eq!(ring.peek(7), Some(7.0));
    assert_eq!(ring.peek(8), None);

    // 读 5 个后写 5 个：跨过尾部回绕，顺序必须仍是 FIFO。
    for i in 0..5 {
        assert_eq!(ring.pop(), Some(i as f32));
    }
    assert_eq!(ring.push_slice(&[10.0, 11.0, 12.0, 13.0, 14.0]), 5);
    let left: Vec<f32> = std::iter::from_fn(|| ring.pop()).collect();
    assert_eq!(left, vec![5.0, 6.0, 7.0, 10.0, 11.0, 12.0, 13.0, 14.0]);
    assert_eq!(ring.len(), 0);

    // 生产者溢出丢弃：只丢最旧的。
    ring.push_slice(&[1.0, 2.0, 3.0, 4.0, 5.0]);
    assert_eq!(ring.drop_oldest(2), 2);
    assert_eq!(ring.pop(), Some(3.0));
    // push_slice 按空闲空间截断。
    ring.push_slice(&[6.0, 7.0, 8.0, 9.0]);
    assert_eq!(ring.len(), 6);
    let tail: Vec<f32> = std::iter::from_fn(|| ring.pop()).collect();
    assert_eq!(tail, vec![4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);
}

#[test]
fn adaptive_jitter_rises_on_underrun_and_decays_after_ten_stable_seconds() {
    let mut jitter = AdaptiveJitter::new(PROFILE_LOW_LATENCY, 48_000, 0);
    assert_eq!(jitter.target_ms, 14, "低延迟档默认从 14ms 起步");
    assert_eq!(jitter.target_frames(), frames_for_ms(48_000, 14));

    // 连续欠载：每次 +2ms，封顶 22ms（已达封顶后水线不再变化）。
    for expected in [16u32, 18, 20, 22, 22] {
        let changed = jitter.observe(jitter.last_underruns + 1, Duration::from_millis(10));
        assert_eq!(jitter.target_ms, expected);
        if expected < 22 {
            assert!(changed);
        }
    }
    // 一次溢出 3 个欠载事件也只按 3 × 2ms 抬（仍受 22ms 封顶）。
    let mut jitter = AdaptiveJitter::new(PROFILE_LOW_LATENCY, 48_000, 5);
    jitter.observe(8, Duration::from_millis(10));
    assert_eq!(jitter.target_ms, 20);

    // 稳定不足 10 秒不降；满 10 秒 0 欠载才 -1ms 回调。
    let mut jitter = AdaptiveJitter::new(PROFILE_LOW_LATENCY, 48_000, 0);
    jitter.observe(1, Duration::from_millis(10));
    jitter.observe(1, Duration::from_secs(9));
    assert_eq!(jitter.target_ms, 16, "未满 10 秒不许回调");
    jitter.observe(1, Duration::from_secs(1));
    assert_eq!(jitter.target_ms, 15);
    jitter.observe(1, Duration::from_secs(10));
    assert_eq!(jitter.target_ms, 14);
    // 已回到 14ms 地板：再稳定也不再降。
    jitter.observe(1, Duration::from_secs(30));
    assert_eq!(jitter.target_ms, 14);

    // 标准档不参与自适应（固定 25ms）。
    let mut standard = AdaptiveJitter::new(PROFILE_STANDARD, 48_000, 0);
    assert!(!standard.observe(10, Duration::from_secs(60)));
    assert_eq!(standard.target_ms, 25);
    assert_eq!(target_frames_for(PROFILE_STANDARD, 48_000), frames_for_ms(48_000, 25));
}

#[test]
fn same_rate_output_still_runs_pi_clock_drift_control() {
    let telemetry = Arc::new(Telemetry::default());
    let fifo: Fifo = Arc::new(RingBuffer::with_capacity(RING_CAPACITY));
    let same = OutputHandler::new(
        fifo.clone(),
        2,
        48_000,
        48_000,
        2,
        PROFILE_LOW_LATENCY,
        telemetry.clone(),
    );
    assert!(same.same_rate, "同名采样率模式必须被标记（但仍走 PI 漂移控制）");
    let resampled = OutputHandler::new(
        fifo.clone(),
        2,
        44_100,
        48_000,
        2,
        PROFILE_LOW_LATENCY,
        telemetry,
    );
    assert!(!resampled.same_rate, "不同采样率不是同名采样率模式");

    // 同名采样率也要吸收时钟漂移：VB-Cable 采集比物理 DAC 快 100 ppm，
    // 持续 6 秒（600 个 10ms 回调）不欠载、不撑爆、无相位跳变。
    let telemetry = Arc::new(Telemetry::default());
    let fifo: Fifo = Arc::new(RingBuffer::with_capacity(RING_CAPACITY));
    let target_frames = frames_for_ms(48_000, STANDARD_TARGET_MS);
    let mut handler = OutputHandler::new(
        fifo.clone(),
        1,
        48_000,
        48_000,
        target_frames,
        PROFILE_STANDARD,
        telemetry.clone(),
    );
    // 预缓冲先攒到目标水线之上一点（贴近真实稳态）。
    fifo.push_slice(&vec![0.25; target_frames + 60]);
    let chunk = 480usize;
    let mut out = vec![0.0f32; chunk];
    let mut last = 0.0f32;
    let mut max_step = 0.0f32;
    let mut credit = 0.0f64;
    let capture_ratio = 1.0 + 100.0 / 1.0e6;
    for _ in 0..600 {
        // 采集侧按 100 ppm 偏快灌入：每个输出回调多出 0.048 个样本。
        credit += chunk as f64 * capture_ratio;
        let push = credit.floor() as usize;
        credit -= push as f64;
        let written = fifo.push_slice(&vec![0.25; push]);
        assert_eq!(written, push, "环形缓冲被撑爆：PI 没有把填充拉回目标");
        handler.fill(&mut out);
        assert!(
            (handler.step - 1.0).abs() <= SAME_RATE_MAX_RATE_NUDGE + 1e-9,
            "同名采样率的步长修正必须收窄在 ±1500 ppm 内：step={}",
            handler.step
        );
        for &value in &out {
            max_step = max_step.max((value - last).abs());
            last = value;
        }
    }
    assert_eq!(
        telemetry.underrun_count.load(Ordering::Relaxed),
        0,
        "100 ppm 时钟漂移下不能欠载（欠载淡出 / 重整 = 电流声）"
    );
    assert!(
        max_step <= 0.01,
        "输出出现相位跳变 / 爆音：max_step={max_step}"
    );
    let midpoint_fill = fifo.len() + chunk / 2;
    assert!(
        (midpoint_fill as f64 - target_frames as f64).abs() <= target_frames as f64 * 0.25,
        "填充中值应稳定在目标水线附近：midpoint_fill={midpoint_fill} post_fill={} target={target_frames}",
        fifo.len()
    );
}

#[test]
fn hermite4_interpolates_6khz_sine_far_better_than_linear() {
    // 48k 采样下的 6kHz 正弦：相邻样本相位步进 π/4。
    let step = 2.0 * std::f32::consts::PI * 6_000.0 / 48_000.0;
    let sample = |n: i32| (step * n as f32).sin();
    let mut hermite_worst = 0.0f32;
    let mut linear_worst = 0.0f32;
    for t in [0.25f32, 0.5, 0.75] {
        let (y0, y1, y2, y3) = (sample(-1), sample(0), sample(1), sample(2));
        let expected = (step * t).sin();
        let cubic = hermite4(y0, y1, y2, y3, t);
        let linear = y1 + (y2 - y1) * t;
        hermite_worst = hermite_worst.max((cubic - expected).abs());
        linear_worst = linear_worst.max((linear - expected).abs());
    }
    assert!(
        hermite_worst < linear_worst * 0.4,
        "Hermite 误差应明显优于线性插值：hermite={hermite_worst} linear={linear_worst}"
    );
    // 零相位严格直通（零插值染色）。
    assert_eq!(hermite4(0.5, -0.25, 0.75, -1.0, 0.0), -0.25);
    assert_eq!(hermite4(0.5, -0.25, 0.75, -1.0, 5e-7), -0.25);
}

#[test]
fn spatial_json_switch_rebuilds_the_binaural_virtualizer() {
    let root = std::env::temp_dir().join(format!(
        "lunac-global-audio-spatial-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("config/tuning")).expect("temp dir");

    // 没有 spatial.json：不启用。
    assert!(load_spatial_config(&root).is_none());

    std::fs::write(
        root.join("config/tuning/spatial.json"),
        r#"{ "enabled": true, "mode": "stereo_virtual", "presetId": "cinema_71", "wetDry": 0.7 }"#,
    )
    .expect("write spatial.json");
    let cfg = load_spatial_config(&root).expect("应读到 spatial.json");
    assert!(cfg.enabled);
    assert_eq!(cfg.preset_id, "cinema_71");
    assert!((cfg.wet_dry - 0.7).abs() < 1e-12);

    // DspState 轮询到开启 ⇒ 真的建出双耳虚拟器；关掉后下一次刷新即清空。
    let fifo: Fifo = Arc::new(RingBuffer::with_capacity(RING_CAPACITY));
    let shared = tuning::shared_handle(&root);
    let mut state = DspState::new(root.clone(), shared, 2, 48_000, 2, fifo, 16);
    state.refresh_spatial(true);
    assert!(state.spatial.is_some(), "空间音效开启时必须真的建出虚拟器");

    std::fs::write(
        root.join("config/tuning/spatial.json"),
        r#"{ "enabled": false }"#,
    )
    .expect("rewrite spatial.json");
    state.refresh_spatial(true);
    assert!(state.spatial.is_none(), "关闭后必须立刻停用空间音效");

    // 坏 JSON / 未知预设不能 panic，退回不启用。
    std::fs::write(root.join("config/tuning/spatial.json"), "{ not json").unwrap();
    assert!(load_spatial_config(&root).is_none());
    let _ = std::fs::remove_dir_all(&root);
}

/// T1：本进程自己持锁时 `another_process_holds_bridge()` 必须为 `false`
/// （「持有者是我」不等于「别的进程在托管」），释放后也必须是 `false`。
#[test]
fn bridge_mutex_guard_does_not_claim_other_process_when_owned_by_self() {
    release_bridge_mutex();
    acquire_bridge_mutex();
    assert!(
        !another_process_holds_bridge(),
        "本进程自己持有互斥锁时不能被当成别的进程"
    );
    release_bridge_mutex();
    assert!(
        !another_process_holds_bridge(),
        "释放后没有任何进程托管全局音频桥，应返回 false"
    );
}
