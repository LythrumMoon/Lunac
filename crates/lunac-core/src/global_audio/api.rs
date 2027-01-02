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
    // 麦克风 & 蓝牙 HFP 风险检测：默认录音设备读取失败只当作未知，绝不阻塞 / 报错。
    let default_capture_device = default_capture_device_name();
    let mut mic_risk_warning = risk_warning_for_capture(default_capture_device.as_deref());
    let bluetooth_hfp_risk = detects_bluetooth_hfp(
        default_capture_device.as_deref(),
        selected_output.as_deref(),
    );
    if bluetooth_hfp_risk && mic_risk_warning.is_none() {
        mic_risk_warning = Some(
            "检测到蓝牙耳机，游戏开麦可能触发 HFP 免提降质；建议在「麦克风与声效」启用纯净隔离或指定独立麦克风"
                .to_string(),
        );
    }
    let vbcable_internal_rate = if installed {
        read_vbcable_internal_rate()
    } else {
        None
    };
    let sample_rate_mismatch_warning = sample_rate_mismatch_hint(
        vbcable_internal_rate,
        snapshot.telemetry.input_sample_rate,
        snapshot.telemetry.output_sample_rate,
    );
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
        anti_ducking: cfg.anti_ducking,
        dac_direct: cfg.dac_direct,
        default_capture_device,
        mic_risk_warning,
        bluetooth_hfp_risk,
        vbcable_internal_rate,
        sample_rate_mismatch_warning,
    }
}

/// 读取 `HKLM\SOFTWARE\VB-Audio\Cable\VBAudioCableWDM_SR` 内部采样率（Hz）。
///
/// 使用轻量 `reg.exe` 查询一次并进程内短缓存（5 秒），避免轮询频繁起子进程。
#[cfg(windows)]
fn read_vbcable_internal_rate() -> Option<u32> {
    use std::os::windows::process::CommandExt;
    use std::sync::OnceLock;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    static CACHE: OnceLock<Mutex<(Option<Instant>, Option<u32>)>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new((None, None)));
    if let Ok(guard) = cache.lock() {
        if let Some(at) = guard.0 {
            if at.elapsed() < Duration::from_secs(5) {
                return guard.1;
            }
        }
    }
    let output = std::process::Command::new("reg.exe")
        .args([
            "query",
            r"HKLM\SOFTWARE\VB-Audio\Cable",
            "/v",
            "VBAudioCableWDM_SR",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let rate = if output.status.success() {
        let text = String::from_utf8_lossy(&output.stdout);
        parse_reg_dword_value(&text, "VBAudioCableWDM_SR")
    } else {
        None
    };
    if let Ok(mut guard) = cache.lock() {
        *guard = (Some(Instant::now()), rate);
    }
    rate
}

#[cfg(not(windows))]
fn read_vbcable_internal_rate() -> Option<u32> {
    None
}

/// 从 `reg query` 输出中提取 `REG_DWORD 0x...` 的整数值（纯函数，便于单测）。
pub(super) fn parse_reg_dword_value(stdout: &str, value_name: &str) -> Option<u32> {
    for line in stdout.lines() {
        if !line.contains(value_name) {
            continue;
        }
        let token = line.split_whitespace().last()?;
        if let Some(hex) = token
            .strip_prefix("0x")
            .or_else(|| token.strip_prefix("0X"))
        {
            return u32::from_str_radix(hex, 16).ok();
        }
        if let Ok(dec) = token.parse::<u32>() {
            return Some(dec);
        }
    }
    None
}

/// 检测 VB-Cable 内部采样率与系统端点采样率错配（96k 端点撞 48k 虚拟声卡必出闷音/电音）。
pub(super) fn sample_rate_mismatch_hint(
    vbcable_sr: Option<u32>,
    input_sr: u32,
    output_sr: u32,
) -> Option<String> {
    let cable_sr = vbcable_sr?;
    if cable_sr == 0 {
        return None;
    }
    let active_sr = if input_sr > 0 {
        input_sr
    } else if output_sr > 0 {
        output_sr
    } else {
        return None;
    };
    if active_sr != cable_sr {
        return Some(format!(
            "检测到 VB-Cable 内部采样率（{} Hz）与系统音频端点（{} Hz）不一致，会触发多重异步重采样导致闷音与电音；请在 Windows 声音高级属性中将 CABLE 与物理输出统一设为 24-bit {} Hz（或在 VBCABLE Control Panel 对齐采样率）。",
            cable_sr, active_sr, cable_sr
        ));
    }
    if input_sr > 0 && output_sr > 0 && input_sr != output_sr {
        return Some(format!(
            "检测到采集端（{} Hz）与物理输出端（{} Hz）采样率不一致，建议统一为 24-bit 48000 Hz 以消除跨采样率重采样损耗。",
            input_sr, output_sr
        ));
    }
    None
}

/// 读取当前系统默认录音设备的友好名；任何失败都返回 `None`。
fn default_capture_device_name() -> Option<String> {
    let host = cpal::default_host();
    let device = host.default_input_device()?;
    let name = device
        .description()
        .map(|description| description.name().to_string())
        .unwrap_or_default();
    let trimmed = name.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// 默认录音设备落在虚拟声卡（CABLE Output）上时的风险提示。
fn risk_warning_for_capture(capture: Option<&str>) -> Option<String> {
    let lower = capture.unwrap_or("").to_ascii_lowercase();
    if lower.contains("cable") || lower.contains("vb-audio") {
        Some(
            "当前系统默认麦克风为 CABLE Output，游戏开麦会串入系统声，请在系统声音中将物理麦克风设为默认录音设备"
                .to_string(),
        )
    } else {
        None
    }
}

/// 默认录音 / 物理输出是否涉及蓝牙耳机或 Hands-Free（HFP）端点。
fn detects_bluetooth_hfp(capture: Option<&str>, physical_output: Option<&str>) -> bool {
    const CAPTURE_KEYWORDS: [&str; 3] = ["hands-free", "headset", "hfp"];
    const OUTPUT_KEYWORDS: [&str; 11] = [
        "hands-free",
        "headset",
        "xm4",
        "xm5",
        "enco",
        "airpods",
        "freebuds",
        "buds",
        "b900",
        "ze3000",
        "bluetooth",
    ];
    let capture_lower = capture.unwrap_or("").to_ascii_lowercase();
    if CAPTURE_KEYWORDS
        .iter()
        .any(|keyword| capture_lower.contains(keyword))
    {
        return true;
    }
    let output_lower = physical_output.unwrap_or("").to_ascii_lowercase();
    OUTPUT_KEYWORDS
        .iter()
        .any(|keyword| output_lower.contains(keyword))
}

/// Windows 防通信压低：把 `UserDuckingPreference` 写成 3（不执行任何操作）。
///
/// 等价于「声音设置 → 通信 → 不执行任何操作」，防止游戏开麦时 Windows 把其它
/// 声音自动压低 80%。`enabled == false` 时还原 Windows 默认值 1（压低 80%）。
/// 只跑无窗口 `reg.exe`，失败返回错误由调用方记录日志，绝不崩溃。
#[cfg(windows)]
pub fn apply_windows_anti_ducking(enabled: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let value = if enabled { "3" } else { "1" };
    let output = std::process::Command::new("reg.exe")
        .args([
            "add",
            r"HKCU\Software\Microsoft\Multimedia\Audio",
            "/v",
            "UserDuckingPreference",
            "/t",
            "REG_DWORD",
            "/d",
            value,
            "/f",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("调用 reg.exe 失败：{e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let message = String::from_utf8_lossy(&output.stderr);
        Err(format!(
            "reg.exe 写入 UserDuckingPreference 失败（{}）：{}",
            output.status,
            message.trim()
        ))
    }
}

/// 非 Windows：没有该注册表项，空实现。
#[cfg(not(windows))]
pub fn apply_windows_anti_ducking(_enabled: bool) -> Result<(), String> {
    Ok(())
}

/// 更新防通信压低 / DAC 直通开关：立即落盘并即时生效。
///
/// · `anti_ducking` 变化时立刻调用 `apply_windows_anti_ducking`（失败只记日志）；
/// · `dac_direct` 变化且桥正在跑时，请求桥线程重连（输出流按新缓冲策略重建）。
pub fn apply_audio_options(
    root: &Path,
    anti_ducking: Option<bool>,
    dac_direct: Option<bool>,
) -> Result<GlobalAudioStatus, GlobalAudioError> {
    let mut cfg = load_config(root);
    if let Some(value) = anti_ducking {
        cfg.anti_ducking = value;
        if let Err(error) = apply_windows_anti_ducking(value) {
            eprintln!("[global-audio] apply anti-ducking failed: {error}");
        }
    }
    let dac_changed = dac_direct.is_some_and(|value| value != cfg.dac_direct);
    if let Some(value) = dac_direct {
        cfg.dac_direct = value;
    }
    save_config(root, &cfg).map_err(|e| GlobalAudioError::new("PERSIST_FAILED", e))?;
    if dac_changed {
        if let Ok(guard) = BRIDGE.lock() {
            if let Some(bridge) = guard.as_ref() {
                bridge.dac_direct.store(cfg.dac_direct, Ordering::SeqCst);
                if bridge.running.load(Ordering::SeqCst) {
                    bridge.restart.store(true, Ordering::SeqCst);
                }
            }
        }
    }
    Ok(status(root))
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
    // 防游戏开麦通信压低：启动全局桥时按配置自动应用一次（失败仅记日志）。
    if cfg.anti_ducking {
        if let Err(error) = apply_windows_anti_ducking(true) {
            eprintln!("[global-audio] apply anti-ducking failed: {error}");
        }
    }
    let dac_direct = Arc::new(AtomicBool::new(cfg.dac_direct));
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
        dac_direct: dac_direct.clone(),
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
            restart: restart.clone(),
            dac_direct,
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
