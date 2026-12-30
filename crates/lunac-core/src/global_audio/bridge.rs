//! 全局音频桥生命周期：启动、守护循环、快照与停止。
//!
//! 切片 C5：由 `global_audio.rs` 原样拆出，逻辑与常量一字未改。

use super::*;

/// 实时遥测：音频回调只写原子量，状态接口只读快照，彼此不阻塞。
#[derive(Default)]
pub(super) struct Telemetry {
    pub(super) underrun_count: AtomicU64,
    /// 采集回调累计次数：用于启动后 1.5s 首帧自愈判断。
    pub(super) input_callbacks: AtomicU64,
    /// 毫秒 × 10（定点，避免 f32 原子不存在）。
    pub(super) latency_ms_x10: AtomicU64,
    pub(super) input_sample_rate: AtomicU32,
    pub(super) output_sample_rate: AtomicU32,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct TelemetrySnapshot {
    pub(super) underrun_count: u64,
    pub(super) latency_ms_x10: u64,
    pub(super) input_sample_rate: u32,
    pub(super) output_sample_rate: u32,
}

impl Telemetry {
    pub(super) fn snapshot(&self) -> TelemetrySnapshot {
        TelemetrySnapshot {
            underrun_count: self.underrun_count.load(Ordering::Relaxed),
            latency_ms_x10: self.latency_ms_x10.load(Ordering::Relaxed),
            input_sample_rate: self.input_sample_rate.load(Ordering::Relaxed),
            output_sample_rate: self.output_sample_rate.load(Ordering::Relaxed),
        }
    }
}

pub(super) struct Bridge {
    pub(super) stop: Arc<AtomicBool>,
    pub(super) running: Arc<AtomicBool>,
    pub(super) error: Arc<Mutex<Option<String>>>,
    pub(super) selected_output: Option<String>,
    pub(super) telemetry: Arc<Telemetry>,
    pub(super) handle: Option<std::thread::JoinHandle<()>>,
}

pub(super) static BRIDGE: Mutex<Option<Bridge>> = Mutex::new(None);

pub(super) struct BridgeSnapshot {
    pub(super) running: bool,
    pub(super) error: Option<String>,
    pub(super) selected_output: Option<String>,
    pub(super) telemetry: TelemetrySnapshot,
}

pub(super) fn bridge_snapshot() -> BridgeSnapshot {
    let Ok(guard) = BRIDGE.lock() else {
        return BridgeSnapshot {
            running: false,
            error: None,
            selected_output: None,
            telemetry: TelemetrySnapshot::default(),
        };
    };
    match guard.as_ref() {
        Some(bridge) => BridgeSnapshot {
            running: bridge.running.load(Ordering::SeqCst),
            error: bridge
                .error
                .lock()
                .ok()
                .and_then(|slot| slot.clone()),
            selected_output: bridge.selected_output.clone(),
            telemetry: bridge.telemetry.snapshot(),
        },
        None => BridgeSnapshot {
            running: false,
            error: None,
            selected_output: None,
            telemetry: TelemetrySnapshot::default(),
        },
    }
}

/// 停桥：置位 -> join。幂等；没起过也算成功。
pub(super) fn stop_bridge() {
    let bridge = match BRIDGE.lock() {
        Ok(mut guard) => guard.take(),
        Err(_) => None,
    };
    if let Some(mut bridge) = bridge {
        bridge.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = bridge.handle.take() {
            let _ = handle.join();
        }
        bridge.running.store(false, Ordering::SeqCst);
    }
    // T1：本进程不再托管全局音频桥，把具名互斥锁一并交还（幂等）。
    release_bridge_mutex();
}

#[derive(Debug, Clone)]
pub(super) struct DeviceSelector {
    pub(super) id: String,
    pub(super) name: String,
}

pub(super) struct BridgeSpec {
    pub(super) root: PathBuf,
    pub(super) cable_output: DeviceSelector,
    pub(super) output: DeviceSelector,
    pub(super) buffer_profile: String,
}

/// 把两条流真正建起来（必须在**桥线程内**调用：cpal 的 Stream 不能跨线程搬）。
pub(super) fn start_bridge(
    spec: &BridgeSpec,
    restart: &Arc<AtomicBool>,
    error: &Arc<Mutex<Option<String>>>,
    telemetry: &Arc<Telemetry>,
) -> Result<(cpal::Stream, cpal::Stream), String> {
    let probe = probe_devices();
    // 成对匹配：优先用桥建起来时选定的 CABLE Output（它已与 CABLE Input 同版本）；
    // 重连时重新成对，绝不回退到「随便找个 CABLE Output」而跟 CABLE Input 错配。
    let cable = probe
        .inputs
        .iter()
        .find(|entry| entry.id == spec.cable_output.id || entry.name == spec.cable_output.name)
        .or_else(|| matched_cable(&probe).map(|(_, capture)| capture))
        .ok_or_else(|| "找不到成对的 CABLE Output 采集设备".to_string())?;
    let output = find_output(&probe, Some(spec.output.id.as_str()))
        .or_else(|| find_output(&probe, Some(spec.output.name.as_str())))
        .ok_or_else(|| "没有可用的物理输出设备".to_string())?;

    let input_config = cable
        .device
        .default_input_config()
        .map_err(|e| format!("读取采集设备格式失败：{e}"))?;
    let in_rate = input_config.sample_rate();
    let in_channels = input_config.channels() as usize;
    if in_channels == 0 || in_rate == 0 {
        return Err("采集设备的声道数 / 采样率为 0".to_string());
    }
    let output_config = choose_output_config(&output.device, in_rate)
        .ok_or_else(|| format!("输出设备 {} 没有可用格式", output.name))?;
    let out_rate = output_config.sample_rate();
    let out_channels = output_config.channels() as usize;
    if out_channels == 0 || out_rate == 0 {
        return Err("输出设备的声道数 / 采样率为 0".to_string());
    }
    telemetry
        .input_sample_rate
        .store(in_rate, Ordering::Relaxed);
    telemetry
        .output_sample_rate
        .store(out_rate, Ordering::Relaxed);

    let target_frames = target_frames_for(&spec.buffer_profile, in_rate);
    let max_frames = max_frames_for(&spec.buffer_profile, in_rate);

    let fifo: Fifo = Arc::new(RingBuffer::with_capacity(RING_CAPACITY));
    let shared = tuning::shared_handle(&spec.root);
    let handler = InputHandler {
        dsp: DspState::new(
            spec.root.clone(),
            shared,
            in_channels,
            in_rate,
            out_channels,
            fifo.clone(),
            max_frames,
        ),
        telemetry: telemetry.clone(),
        realtime: RealtimeBoost::new(),
    };
    let output_handler = OutputHandler::new(
        fifo,
        out_channels,
        in_rate,
        out_rate,
        target_frames,
        &spec.buffer_profile,
        telemetry.clone(),
    );

    let input_stream = build_input_stream(
        &cable.device,
        &input_config,
        handler,
        restart.clone(),
        error.clone(),
    )?;
    let output_stream = build_output_stream(
        &output.device,
        &output_config,
        output_handler,
        restart.clone(),
        error.clone(),
    )?;
    input_stream
        .play()
        .map_err(|e| format!("启动采集流失败：{e}"))?;
    output_stream
        .play()
        .map_err(|e| format!("启动输出流失败：{e}"))?;
    // T1：桥真正跑起来 ⇒ 本进程正式托管全局音频桥，拿住跨进程互斥锁，
    // 让随后启动的其他 Lunac 实例（冒烟测试 / 临时子进程）不敢乱动默认播放设备。
    acquire_bridge_mutex();
    Ok((input_stream, output_stream))
}

/// 让内置播放器按当前默认输出设备重建 WASAPI 流。
///
/// 走一次性轻量线程：调用点可能在桥线程 / 端点守护线程里，绝不持着音频桥锁
/// 去碰播放器的会话锁（避开任何锁顺序问题）。
pub(super) fn rebind_player_output() {
    let spawned = std::thread::Builder::new()
        .name("lunac-player-rebind".to_string())
        .spawn(|| {
            crate::player::rebind_output_device();
        });
    if let Err(error) = spawned {
        eprintln!("[global-audio] spawn player rebind thread failed: {error}");
    }
}

/// 睡 `total`，但每 50ms 检查一次 stop；返回 false 表示期间用户要求停止。
pub(super) fn sleep_interruptible(stop: &Arc<AtomicBool>, total: Duration) -> bool {
    let mut remaining = total;
    while !remaining.is_zero() {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        let chunk = remaining.min(Duration::from_millis(50));
        std::thread::sleep(chunk);
        remaining = remaining.saturating_sub(chunk);
    }
    !stop.load(Ordering::SeqCst)
}

pub(super) fn bridge_loop(
    spec: BridgeSpec,
    stop: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    restart: Arc<AtomicBool>,
    telemetry: Arc<Telemetry>,
    ready: mpsc::Sender<Result<(), String>>,
    _root: PathBuf,
    _cable_input_name: String,
) {
    let mut ready_sent = false;
    let mut backoff = STREAM_RESTART_DELAY;
    // 启动后 1.5s 无采集回调只允许自愈一次，避免纯静音桌面无限重启。
    let mut first_frame_self_healed = false;
    // G1：默认输出 / 热插拔守护已改为 IMMNotificationClient 事件回调（见
    // `endpoint_watch`），桥线程不再做 3 秒轮询看门狗，只剩 100ms 的停桥响应与
    // 1.5s 首帧自愈检查。
    loop {
        if stop.load(Ordering::SeqCst) {
            running.store(false, Ordering::SeqCst);
            return;
        }
        match start_bridge(&spec, &restart, &error, &telemetry) {
            Ok(streams) => {
                if let Ok(mut slot) = error.lock() {
                    *slot = None;
                }
                running.store(true, Ordering::SeqCst);
                backoff = STREAM_RESTART_DELAY;
                if !ready_sent {
                    let _ = ready.send(Ok(()));
                    ready_sent = true;
                    // 默认输出已切到配对 CABLE：把内置播放器已打开的 WASAPI 流迁到新默认设备。
                    rebind_player_output();
                }
                // 新流启动时记录采集回调基线：1.5s 后仍没涨说明 WASAPI 流没真正绑上。
                let callbacks_at_start = telemetry.input_callbacks.load(Ordering::Relaxed);
                let stream_started_at = Instant::now();
                while !stop.load(Ordering::SeqCst) && !restart.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(100));
                    if !first_frame_self_healed
                        && stream_started_at.elapsed() >= Duration::from_millis(1500)
                        && telemetry.input_callbacks.load(Ordering::Relaxed) == callbacks_at_start
                    {
                        first_frame_self_healed = true;
                        eprintln!(
                            "[global-audio] input stream had no callbacks within 1500ms, rebinding WASAPI streams"
                        );
                        restart.store(true, Ordering::SeqCst);
                        break;
                    }
                }
                drop(streams);
                running.store(false, Ordering::SeqCst);
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                // Windows 切采样率 / 拔插：旧流必须完全释放后再重新探测。
                restart.store(false, Ordering::SeqCst);
                if !sleep_interruptible(&stop, STREAM_RESTART_DELAY) {
                    return;
                }
            }
            Err(message) => {
                set_stream_error(&error, message.clone());
                running.store(false, Ordering::SeqCst);
                if !ready_sent {
                    // 首次启动失败：set_global_mode 必须立刻知道，而不是假装成功。
                    let _ = ready.send(Err(message));
                    return;
                }
                // 设备暂时不可用：有界退避（350ms → 2s）后继续重试，只有 stop 才退出。
                if !sleep_interruptible(&stop, backoff) {
                    return;
                }
                backoff = (backoff * 2).min(STREAM_MAX_BACKOFF);
            }
        }
    }
}

// ── 对外：状态 / 切换 ───────────────────────────────────────────────
