//! 对外命令入口：状态查询、`set_mode` 与 `set_global_mode`。
//!
//! 切片 C5：由 `global_audio.rs` 原样拆出，逻辑与常量一字未改。

use super::*;

/// 读全局音频状态（会现场枚举设备；无设备时给空列表 + error）。
pub fn status(root: &Path) -> GlobalAudioStatus {
    let cfg = load_config(root);
    let probe = probe_devices();
    let (cable_input, cable_output, installed) = detect_vbcable(&probe);
    let output_devices: Vec<AudioOutputDevice> = probe
        .outputs
        .iter()
        // 不把 CABLE Input 放进可选列表：选它 = 把输出又写回回环，直接啸叫。
        // Batch 14：虚拟声卡的两个端点都严格排掉，只列真实物理扬声器。
        .filter(|entry| !is_vbcable_output(&entry.name) && !is_vbcable_input(&entry.name))
        .map(|entry| AudioOutputDevice {
            id: entry.id.clone(),
            name: entry.name.clone(),
            is_default: entry.is_default,
        })
        .collect();
    let snapshot = bridge_snapshot();
    let (running, bridge_error, bridge_output) = (
        snapshot.running,
        snapshot.error,
        snapshot.selected_output,
    );
    let error = bridge_error.or_else(|| probe.error.clone());
    // selectedOutput 永远是真实物理输出设备：桥上报的值先过一遍物理设备校验，
    // 不在可用列表里就落回持久化记录 / 第一个物理设备 —— 虚拟声卡绝不能顶上来，
    // 否则 UI 会「切扬声器自动跳回虚拟声卡」。
    let physical = |candidate: Option<&str>| -> Option<String> {
        let candidate = candidate?.trim();
        if candidate.is_empty() {
            return None;
        }
        output_devices
            .iter()
            .find(|device| device.id == candidate || device.name == candidate)
            .map(|device| device.name.clone())
    };
    let selected_output = physical(bridge_output.as_deref())
        .or_else(|| physical(cfg.selected_output.as_deref()))
        .or_else(|| {
            output_devices
                .iter()
                .find(|device| device.is_default)
                .or_else(|| output_devices.first())
                .map(|device| device.name.clone())
        });
    GlobalAudioStatus {
        mode: normalize_mode(&cfg.audio_mode),
        vbcable_installed: installed,
        cable_input_name: cable_input,
        cable_output_name: cable_output,
        output_devices,
        selected_output,
        running: running && installed,
        error,
        buffer_profile: cfg.buffer_profile.clone(),
        latency_ms: snapshot.telemetry.latency_ms_x10 as f32 / 10.0,
        underrun_count: snapshot.telemetry.underrun_count,
        input_sample_rate: snapshot.telemetry.input_sample_rate,
        output_sample_rate: snapshot.telemetry.output_sample_rate,
        input_channels: snapshot.telemetry.input_channels,
        output_channels: snapshot.telemetry.output_channels,
    }
}

/// 切到 `internal` / `global`，可选同时切换抖动缓冲档位。
///
/// `global = true` 时：没有 VB-Cable -> `VBCABLE_NOT_INSTALLED`；否则起桥并**等它真的
/// 把两条流打开**再返回（起不来就当失败，绝不假装已切过去）。
///
/// `buffer_profile` 为 `None` 时保留当前持久化的档位；给了值会先归一化
/// （`low-latency` / `lowLatency` / `low_latency` 都认），未知值回落到 `standard`。
pub fn set_mode(
    root: &Path,
    global: bool,
    output_device: Option<&str>,
    buffer_profile: Option<&str>,
) -> Result<GlobalAudioStatus, GlobalAudioError> {
    let requested_profile = buffer_profile
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(normalize_buffer_profile);

    if !global {
        stop_endpoint_watch();
        stop_bridge();
        let mut cfg = load_config(root);
        cfg.audio_mode = "internal".to_string();
        if let Some(selected) = output_device.map(str::trim).filter(|value| !value.is_empty()) {
            cfg.selected_output = Some(selected.to_string());
        }
        if let Some(profile) = requested_profile {
            cfg.buffer_profile = profile;
        }
        save_config(root, &cfg)
            .map_err(|e| GlobalAudioError::new("PERSIST_FAILED", e))?;
        // 关掉全局模式必须把 Windows 默认播放设备切回接管前的物理扬声器，
        // 否则用户「没声音」（系统混音还在往虚拟声卡里灌）。回退失败只记
        // 日志：模式切换本身不能被一个 COM 错挡住。
        if let Err(error) = restore_default_output(root) {
            eprintln!("[global-audio] restore default output failed: {error}");
        }
        // 默认输出已恢复物理声卡：内置播放器立刻迁回物理声卡继续出声。
        rebind_player_output();
        // 用户主动关掉全局模式：桥不再由本进程托管。
        clear_bridge_owner(root);
        return Ok(status(root));
    }

    let probe = probe_devices();
    let paired = matched_cable(&probe);
    let Some((cable_playback, cable_capture)) = paired else {
        return Err(GlobalAudioError::new(
            "VBCABLE_NOT_INSTALLED",
            "没有检测到成对的 VB-Cable 虚拟声卡（CABLE Input + CABLE Output），请先安装驱动",
        ));
    };
    let cable_playback_name = cable_playback.name.clone();
    let cable = cable_capture;
    // A1：输出设备按「显式请求 > 持久化 GUID > 持久化友好名」逐层匹配。
    //
    // 注意必须逐层**只做匹配**、最后才兜底：`find_output` 自带「系统默认 / 第一台」兜底，
    // 而它永远不返回 None，一旦先拿 GUID 调它，GUID 查不到时就直接落到兜底设备了，
    // 友好名这一层永远轮不到（就是开机自启选错扬声器的成因）。
    let cfg_before = load_config(root);
    let selector_layers = output_selector_layers(
        output_device,
        cfg_before.selected_output.as_deref(),
        cfg_before.selected_output_name.as_deref(),
    );
    let target = selector_layers
        .iter()
        .find_map(|selector| find_output_matching(&probe, selector))
        .or_else(|| find_output(&probe, None));
    let Some(target) = target else {
        return Err(GlobalAudioError::new(
            "NO_OUTPUT_DEVICE",
            "没有可用的物理输出设备（CABLE Input 已排除，避免回环啸叫）",
        ));
    };
    let target_name = target.name.clone();

    stop_endpoint_watch();
    stop_bridge();

    let cfg = load_config(root);
    let profile = requested_profile.unwrap_or_else(|| cfg.buffer_profile.clone());
    let cable_16ch = is_vbcable_16ch(&cable_playback_name);
    let stop = Arc::new(AtomicBool::new(false));
    let running = Arc::new(AtomicBool::new(false));
    let restart = Arc::new(AtomicBool::new(false));
    let error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let telemetry = Arc::new(Telemetry::default());
    let (ready_tx, ready_rx) = mpsc::channel();
    let spec = BridgeSpec {
        root: root.to_path_buf(),
        cable_output: DeviceSelector {
            id: cable.id.clone(),
            name: cable.name.clone(),
        },
        output: DeviceSelector {
            id: target.id.clone(),
            name: target.name.clone(),
        },
        buffer_profile: profile.clone(),
        prefer_multichannel: cable_16ch || is_vbcable_16ch(&cable.name),
    };
    // Batch 20：持久化精确的 endpoint ID（而不是泛化的友好名）。同名/改名场景下
    // 名字会变，ID 不会；`status()` 会把 ID 映回友好名给 UI，`find_output` 也是
    // 「先比 id 再比 name」，所以 ID 与旧版遗留的名字两种取值都能无缝沿用。
    let selected_output = Some(target.id.clone());
    // 接管前的原始物理默认设备：只记一次（已有记录就不覆盖，否则第二次开启
    // 会把「CABLE Input」当成原始设备记下来，回退就回到虚拟声卡了）。
    // 当前默认设备已经是 VB-Cable 时不记（那是上一次没清干净的残留）。
    if load_original_default_output(root).is_none() && !current_default_is_vbcable() {
        if let Ok(current) = crate::audio_endpoint::current_default_output_id() {
            if let Err(error) = save_original_default_output(root, &current) {
                eprintln!("[global-audio] save original default output failed: {error}");
            }
        }
    }
    // 先切系统默认播放设备，再起桥线程：桥线程里绝不能再抢跑切默认设备（否则
    // `was_already_exact_cable` 恒为 true，流重建永远被跳过 -> 开机后必须手动重选扬声器）。
    let was_already_exact_cable = current_default_is_exact_cable(cable_16ch);
    if !was_already_exact_cable {
        if let Err(message) = switch_default_output_to_cable(cable_16ch) {
            return Err(GlobalAudioError::new("DEFAULT_OUTPUT_FAILED", message));
        }
        // Audiosrv 需要时间完成路由与混音格式激活，之后再打开 WASAPI 采集流。
        std::thread::sleep(Duration::from_millis(350));
    }
    let thread_stop = stop.clone();
    let thread_running = running.clone();
    let thread_error = error.clone();
    let thread_restart = restart.clone();
    let thread_telemetry = telemetry.clone();
    let thread_root = root.to_path_buf();
    let thread_cable_name = cable_playback_name.clone();
    let handle = match std::thread::Builder::new()
        .name("lunac-global-audio".to_string())
        .spawn(move || {
            // Audio DSP thread: keep above-normal priority and opt out of EcoQoS.
            crate::audio_thread::protect_current_audio_thread();
            bridge_loop(
                spec,
                thread_stop,
                thread_running,
                thread_error,
                thread_restart,
                thread_telemetry,
                ready_tx,
                thread_root,
                thread_cable_name,
            )
        })
    {
        Ok(handle) => handle,
        Err(e) => {
            if let Err(error) = restore_default_output(root) {
                eprintln!("[global-audio] restore default output failed: {error}");
            }
            rebind_player_output();
            return Err(GlobalAudioError::new(
                "AUDIO_BRIDGE_FAILED",
                format!("起桥线程失败：{e}"),
            ));
        }
    };


    match ready_rx.recv_timeout(Duration::from_secs(8)) {
        Ok(Ok(())) => {}
        Ok(Err(message)) => {
            stop.store(true, Ordering::SeqCst);
            let _ = handle.join();
            if let Err(error) = restore_default_output(root) {
                eprintln!("[global-audio] restore default output failed: {error}");
            }
            rebind_player_output();
            return Err(GlobalAudioError::new("AUDIO_BRIDGE_FAILED", message));
        }
        Err(_) => {
            stop.store(true, Ordering::SeqCst);
            let _ = handle.join();
            if let Err(error) = restore_default_output(root) {
                eprintln!("[global-audio] restore default output failed: {error}");
            }
            rebind_player_output();
            return Err(GlobalAudioError::new(
                "AUDIO_BRIDGE_FAILED",
                "打开全局音频流超时",
            ));
        }
    }

    let mut cfg = load_config(root);
    let previous_mode = cfg.audio_mode.clone();
    cfg.audio_mode = "global".to_string();
    cfg.selected_output = selected_output.clone();
    cfg.selected_output_name = Some(target_name.clone());
    cfg.buffer_profile = profile;
    if let Err(e) = save_config(root, &cfg) {
        stop.store(true, Ordering::SeqCst);
        let _ = handle.join();
        if let Err(error) = restore_default_output(root) {
            eprintln!("[global-audio] restore default output failed: {error}");
        }
        rebind_player_output();
        let mut rollback = load_config(root);
        rollback.audio_mode = previous_mode;
        let _ = save_config(root, &rollback);
        return Err(GlobalAudioError::new("PERSIST_FAILED", e));
    }

    if let Ok(mut guard) = BRIDGE.lock() {
        *guard = Some(Bridge {
            stop,
            running,
            error,
            selected_output,
            telemetry,
            handle: Some(handle),
        });
    }
    // A2：标记「本进程正在托管全局音频」，供下一次热替换的旧进程退出时判断是否跳过恢复。
    claim_bridge_owner(root);
    // G1：事件驱动守护随桥一起上线（IMMNotificationClient 回调，空闲零唤醒）。
    start_endpoint_watch(root, cable_16ch);
    Ok(status(root))
}

/// 把 Windows 默认播放设备切到配对的 CABLE Input，并校验真的切过去了。
///
/// Batch 15：
/// ① 先从 `IMMDeviceEnumerator` 枚举到的真实播放设备里严格解析出 endpoint ID
///    （`resolve_cable_playback_endpoint`），不再用 cpal 的模糊名字；
/// ② 切完立刻用 `current_default_output_id()` 校验；
/// ③ 没切过去（COM 尚未就绪 / 系统刚枚举完设备）等 150ms 自动重试 1 次；
/// ④ 仍失败返回明确中文错误，由上层如实告知用户，不装作托管成功。
#[cfg(windows)]
pub(super) fn switch_default_output_to_cable(prefer_16ch: bool) -> Result<(), String> {
    let endpoint = crate::audio_endpoint::resolve_cable_playback_endpoint(prefer_16ch)?;
    for attempt in 0..2 {
        crate::audio_endpoint::set_default_endpoint(&endpoint.id)?;
        if let Ok(current) = crate::audio_endpoint::current_default_output_id() {
            if current.eq_ignore_ascii_case(&endpoint.id) {
                return Ok(());
            }
        }
        if attempt == 0 {
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    }
    Err(format!(
        "没能把系统默认播放设备切到 {}；请在 Windows 声音设置里手动选择 CABLE Input 后重试",
        endpoint.name
    ))
}

/// 非 Windows：没有 IPolicyConfig / IMMDeviceEnumerator，空实现。
#[cfg(not(windows))]
pub(super) fn switch_default_output_to_cable(_prefer_16ch: bool) -> Result<(), String> {
    Ok(())
}

/// 兼容旧调用方：只切模式 / 输出设备，缓冲档位保持持久化里的值。
pub fn set_global_mode(
    root: &Path,
    global: bool,
    output_device: Option<&str>,
) -> Result<GlobalAudioStatus, GlobalAudioError> {
    set_mode(root, global, output_device, None)
}

// ── 下载器 ───────────────────────────────────────────────────────────

// ── 缓存优先复用（`<root>/cache/vbcable/`）────────────────────────────
