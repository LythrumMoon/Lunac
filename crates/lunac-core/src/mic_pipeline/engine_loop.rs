// 实时麦道：处理循环（run_mic_engine）与引擎线程生命周期同步。

use super::*;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use rodio::cpal;
use rodio::cpal::traits::{DeviceTrait, StreamTrait};
use tuning_engine::voice_dsp::{
    cosine_similarity,
    extract_embedding,
    MicDspChain,
    MicDspConfig,
    VoiceFxProcessor,
    VoiceprintGate,
};
use crate::global_audio;

fn run_mic_engine(root: &Path, stop: &Arc<AtomicBool>) {
    let host = cpal::default_host();
    // 启动期（此刻还没开任何流）取一次配置快照；之后循环里只按版本号读内存快照。
    let snapshot = refresh_runtime_snapshot(root);
    let mic_config = snapshot.mic.clone();
    // 游戏语音双模式（`isolated` / `mixer`）+ 混音总音量：跟配置快照一起走，
    // epoch 一变就在循环里刷新（改模式不必重启麦道线程）。
    let mut game_voice_mode = normalize_game_voice_mode(&mic_config.game_voice_mode);
    let mut mixer_master_volume = mic_config.mixer_master_volume;

    let (input_device, _input_name) = match resolve_mic_input_device(&host, &mic_config.input_device)
    {
        Ok(pair) => pair,
        Err(error) => {
            set_engine_error(Some(error));
            return;
        }
    };
    let input_config = match input_device.default_input_config() {
        Ok(config) => config,
        Err(error) => {
            set_engine_error(Some(format!("读取麦克风采集格式失败：{error}")));
            return;
        }
    };
    let in_rate = input_config.sample_rate().max(8_000);
    let in_queue = Arc::new(SampleRing::with_capacity(ring_capacity(in_rate)));
    let frame_signal = Arc::new(FrameSignal::new());
    let input_stream = match build_mic_input_stream(
        &input_device,
        &input_config,
        in_queue.clone(),
        frame_signal.clone(),
    ) {
        Ok(stream) => stream,
        Err(error) => {
            set_engine_error(Some(error));
            return;
        }
    };
    if let Err(error) = input_stream.play() {
        set_engine_error(Some(format!("启动麦克风采集流失败：{error}")));
        return;
    }

    let mut output_streams: Vec<cpal::Stream> = Vec::new();
    let mut targets: Vec<OutputTarget> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    // 虚拟麦输出：`CABLE In 16ch` 已被全局输出占用，枚举与解析两处都会剔除；
    // 与全局输出发生通道冲突时也跳过（只留本地监听 / 声纹录入），绝不静默撞车。
    let global = global_audio::status(root);
    let global_active = global.mode == "global" && global.vbcable_installed;
    let cable_count = virtual_mic_output_names(&host).len();
    match resolve_virtual_mic_output(&host, &mic_config.virtual_output_device) {
        Ok(Some((device, name))) => {
            if let Some(reason) = detect_channel_conflict(
                global_active,
                &name,
                global.cable_input_name.as_deref(),
                global.cable_output_name.as_deref(),
                cable_count,
            ) {
                errors.push(reason);
            } else if let Some(config) = pick_output_config(&device, in_rate) {
                if let Err(error) =
                    attach_output_stream(&device, &config, in_rate, &mut output_streams, &mut targets)
                {
                    errors.push(error);
                }
            } else {
                errors.push(format!("虚拟麦设备 {name} 没有可用输出格式"));
            }
        }
        Ok(None) => {}
        Err(error) => errors.push(error),
    }

    // 本地监听：物理扬声器（变声试听 / 无虚拟麦时的唯一出声路径）。
    if snapshot.fx.monitor_local {
        if let Some((device, _name)) = resolve_monitor_output(&host) {
            match pick_output_config(&device, in_rate) {
                Some(config) => {
                    if let Err(error) = attach_output_stream(
                        &device,
                        &config,
                        in_rate,
                        &mut output_streams,
                        &mut targets,
                    ) {
                        errors.push(error);
                    }
                }
                None => errors.push("本地监听设备没有可用输出格式".to_string()),
            }
        } else {
            errors.push("没有可用的本地监听输出设备".to_string());
        }
    }

    set_engine_error(if errors.is_empty() {
        None
    } else {
        Some(errors.join("；"))
    });
    telemetry().running.store(true, Ordering::SeqCst);

    let mut dsp = MicDspChain::new(
        MicDspConfig {
            denoise_level: mic_config.denoise_level,
            noise_gate_db: mic_config.noise_gate_db,
            gain_db: mic_config.gain_db,
        },
        in_rate as f32,
    );
    let mut fx = VoiceFxProcessor::new(in_rate as f32);
    apply_voice_fx(&mut fx, &snapshot.fx, None);
    let mut applied_fx = Some(snapshot.fx.clone());
    let mut voiceprint = snapshot.voiceprint.clone();
    let mut gate = VoiceprintGate::new(
        voiceprint.config.mode,
        voiceprint.config.threshold,
        in_rate as f32,
    );

    let mut chunk: Vec<f32> = Vec::with_capacity(2048);
    let mut sim_window: Vec<f32> = Vec::new();
    let sim_window_len = (in_rate as usize / 2).max(1024);
    let mut similarity = 0.0_f32;
    let mut in_level = SILENCE_DB;
    let mut out_level = SILENCE_DB;
    let mut epoch = snapshot.version;

    while !stop.load(Ordering::SeqCst) {
        let current_epoch = CONFIG_EPOCH.load(Ordering::SeqCst);
        if current_epoch != epoch {
            // P1-1：音频线程只按版本号读内存快照（一把读锁 + 一次原子读），不再同步
            // 连读 `mic_pipeline.json` / `voice_fx.json` / `voiceprint.json` 三份磁盘 JSON。
            if let Some(next) = cached_runtime_snapshot() {
                if next.root.as_path() == root && next.version != epoch {
                    epoch = next.version;
                    dsp.set_config(MicDspConfig {
                        denoise_level: next.mic.denoise_level,
                        noise_gate_db: next.mic.noise_gate_db,
                        gain_db: next.mic.gain_db,
                    });
                    apply_voice_fx(&mut fx, &next.fx, applied_fx.as_ref());
                    applied_fx = Some(next.fx.clone());
                    voiceprint = next.voiceprint.clone();
                    gate.set_mode(voiceprint.config.mode);
                    gate.set_threshold(voiceprint.config.threshold);
                    game_voice_mode = normalize_game_voice_mode(&next.mic.game_voice_mode);
                    mixer_master_volume = next.mic.mixer_master_volume;
                }
            }
        }

        chunk.clear();
        let drained = in_queue.drain_into(1024, &mut chunk);
        if drained == 0 {
            in_level = decay_level(in_level);
            out_level = decay_level(out_level);
            publish_mic_levels(
                in_level,
                out_level,
                estimate_latency_ms(&in_queue, &targets, in_rate),
            );
            // Condvar 事件唤醒：有新采集帧立刻醒（<0.1ms），静音时 20ms 上限回落电平并检查 stop。
            if in_queue.len() == 0 && !stop.load(Ordering::Relaxed) {
                frame_signal.wait_timeout(Duration::from_millis(20));
            }
            continue;
        }

        let enrolling = {
            let state = lock_runtime();
            state.enroll_root.as_deref() == Some(root) && !state.enroll_simulated
        };
        let mut gate_similarity: Option<f32> = None;
        let voiceprint_active =
            voiceprint.enrolled && voiceprint.config.enabled && !voiceprint.embedding.is_empty();
        if !enrolling && voiceprint_active {
            sim_window.extend_from_slice(&chunk);
            if sim_window.len() >= sim_window_len {
                let result = extract_embedding(&sim_window, in_rate);
                similarity = if result.embedding.is_empty() {
                    0.0
                } else {
                    cosine_similarity(&voiceprint.embedding, &result.embedding).clamp(-1.0, 1.0)
                };
                set_voiceprint_live(similarity, similarity >= voiceprint.config.threshold);
                sim_window.clear();
            }
            if voiceprint.config.monitor_isolation {
                gate_similarity = Some(similarity);
            }
        }

        let hook = if enrolling {
            PcmStageHook::Enroll {
                root,
                sample_rate: in_rate,
            }
        } else if let Some(value) = gate_similarity {
            PcmStageHook::Gate {
                gate: &mut gate,
                similarity: value,
            }
        } else {
            PcmStageHook::None
        };
        // 实时混音分支：每块 PCM 先把当前生效的模式 / 总音量同步进运行时。
        //   · `isolated` ⇒ `mix_soundboard_into` 直接 no-op：音效板 / 音乐绝不进入
        //     虚拟麦输出流（只剩本地监听），队友绝对听不到；
        //   · `mixer` ⇒ 按 `clip_gain × mixer_master_volume` 混入并软限幅。
        let mix_gain = apply_game_voice_mode(&game_voice_mode, mixer_master_volume);
        let (in_db, out_db) = process_mic_pcm(root, &mut chunk, &mut dsp, &mut fx, mix_gain, hook);
        // Wave 3A：只有 `mixer`（音源混音）才把注册的活跃应用按各自音量混进来；
        // `isolated`（纯净隔离）彻底跳过 —— 队友绝对听不到任何应用 / 游戏声。
        if game_voice_mode == GAME_VOICE_MODE_MIXER {
            mix_active_apps_into(&mut chunk, mixer_master_volume);
        }
        in_level = smooth_level(in_level, in_db);
        out_level = smooth_level(out_level, out_db);
        publish_mic_levels(
            in_level,
            out_level,
            estimate_latency_ms(&in_queue, &targets, in_rate),
        );

        // 重采样（in_rate -> out_rate）已经在输出回调里跟 PI 时钟漂移一起做，
        // 这里只把处理完的 PCM 按原速推进每个目标的无锁环。
        for target in targets.iter_mut() {
            target.ring.push_dropping_oldest(&chunk);
        }
        // 不再 1ms 忙等：仅在输入环已排空时挂到 Condvar，由下一次采集回调直接唤醒。
        if drained < 128 && in_queue.len() == 0 && !stop.load(Ordering::Relaxed) {
            frame_signal.wait_timeout(Duration::from_millis(12));
        }
    }
    drop(input_stream);
    drop(output_streams);
}

fn mic_engine_main(root: PathBuf, stop: Arc<AtomicBool>, alive: Arc<AtomicBool>) {
    alive.store(true, Ordering::SeqCst);
    let generation = telemetry().generation.fetch_add(1, Ordering::SeqCst) + 1;
    run_mic_engine(&root, &stop);
    alive.store(false, Ordering::SeqCst);
    let telemetry = telemetry();
    if telemetry.generation.load(Ordering::SeqCst) == generation {
        reset_telemetry_idle();
    }
}

struct EngineHandle {
    root: PathBuf,
    signature: String,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
    started_at: Instant,
}

fn engine_slot() -> &'static Mutex<Option<EngineHandle>> {
    static SLOT: OnceLock<Mutex<Option<EngineHandle>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

fn lock_engine_slot() -> std::sync::MutexGuard<'static, Option<EngineHandle>> {
    engine_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ── 运行时配置内存快照（P1-1）────────────────────────────────────────
//
// 以前实时线程每看到一次 `CONFIG_EPOCH` 变化就**同步连读 3 份磁盘 JSON**
// （`mic_pipeline.json` + `voice_fx.json` + `voiceprint.json`）：三份文件都落在
// 处理循环里，撞上一次磁盘抖动 / 杀软扫描就是一次欠载。现在控制面（每次
// `sync_mic_engine`，也就是每个 `set_*` 之后）把三份配置提成一份内存快照并带上
// 版本号，实时线程只按版本号读这份内存快照，零磁盘访问。

#[derive(Clone)]
pub(super) struct MicRuntimeSnapshot {
    pub(super) root: PathBuf,
    pub(super) version: u64,
    pub(super) mic: MicConfig,
    pub(super) fx: VoiceFxConfig,
    pub(super) voiceprint: VoiceprintStore,
}

fn snapshot_slot() -> &'static RwLock<Option<Arc<MicRuntimeSnapshot>>> {
    static SLOT: OnceLock<RwLock<Option<Arc<MicRuntimeSnapshot>>>> = OnceLock::new();
    SLOT.get_or_init(|| RwLock::new(None))
}

fn read_snapshot() -> Option<Arc<MicRuntimeSnapshot>> {
    snapshot_slot()
        .read()
        .ok()
        .and_then(|slot| slot.clone())
}

/// 音频线程读内存快照的唯一入口：一把读锁，绝不碰磁盘、绝不读盘后分配大块内存。
fn cached_runtime_snapshot() -> Option<Arc<MicRuntimeSnapshot>> {
    read_snapshot()
}

/// 控制面刷新内存快照（允许读盘）：根目录与版本号都没变时直接复用上一份。
fn refresh_runtime_snapshot(root: &Path) -> Arc<MicRuntimeSnapshot> {
    let version = CONFIG_EPOCH.load(Ordering::SeqCst);
    if let Some(current) = read_snapshot() {
        if current.version == version && current.root.as_path() == root {
            return current;
        }
    }
    let next = Arc::new(MicRuntimeSnapshot {
        root: root.to_path_buf(),
        version,
        mic: load_mic(root),
        fx: load_voice_fx(root),
        voiceprint: load_voiceprint(root),
    });
    if let Ok(mut slot) = snapshot_slot().write() {
        *slot = Some(next.clone());
    }
    next
}

fn engine_signature(snapshot: &MicRuntimeSnapshot) -> String {
    format!(
        "{}|{}|{}",
        snapshot.mic.input_device, snapshot.mic.virtual_output_device, snapshot.fx.monitor_local
    )
}

fn mic_engine_desired(root: &Path, snapshot: &MicRuntimeSnapshot) -> bool {
    if snapshot.mic.enabled {
        return true;
    }
    if snapshot.fx.monitor_local {
        return true;
    }
    let state = lock_runtime();
    state.enroll_root.as_deref() == Some(root) && !state.enroll_simulated
}

/// 旧线程退出等待上限：超过就交给后台回收句柄，绝不把调用方（HTTP 线程）卡死。
const ENGINE_RETIRE_TIMEOUT: Duration = Duration::from_millis(1200);

/// 停掉一条旧引擎线程，并**等它真正退出**（释放 WASAPI 采集 / 输出句柄）。
///
/// P0-4：以前置位 `stop` 后直接 `drop(detached)` 放生 JoinHandle，新线程立刻
/// 打开同一声卡；旧流还握着设备时 WASAPI 共享模式直接失败（切麦克风 / 切虚拟麦 /
/// 开关本地监听全部中招，表现为设备切换失败甚至完全没声）。这里等 `alive` 归零
/// 再返回；超时则把句柄交给后台线程回收（防死锁，绝不无限等待）。
fn stop_and_join(mut handle: EngineHandle) -> bool {
    handle.stop.store(true, Ordering::SeqCst);
    let deadline = Instant::now() + ENGINE_RETIRE_TIMEOUT;
    while handle.alive.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    let exited = !handle.alive.load(Ordering::SeqCst);
    if let Some(join) = handle.join.take() {
        if exited {
            let _ = join.join();
        } else {
            let _ = std::thread::Builder::new()
                .name("lunac-mic-retire".to_string())
                .spawn(move || {
                    let _ = join.join();
                });
        }
    }
    exited
}

/// 单调度入口：按当前配置决定实时麦道线程的启动 / 重启 / 关闭。
///
/// 关闭态不保留任何线程与 cpal 流（0% CPU）。调用方不得持有 `runtime` 锁。
pub(super) fn sync_mic_engine(root: &Path) {
    // 控制面先刷新内存快照：实时线程随后只按版本号读内存，不再自己读盘。
    let snapshot = refresh_runtime_snapshot(root);
    let want = mic_engine_desired(root, &snapshot);
    let signature = engine_signature(&snapshot);
    {
        let mut slot = lock_engine_slot();
        let satisfied = slot.as_ref().is_some_and(|handle| {
            handle.root == root
                && handle.signature == signature
                && !handle.stop.load(Ordering::SeqCst)
                && (handle.alive.load(Ordering::SeqCst)
                    || handle.started_at.elapsed() < Duration::from_secs(2))
        });
        if want && !satisfied {
            if let Some(old) = slot.take() {
                // 等旧线程释放 WASAPI 句柄再起新线程，消除双流抢同一声卡。
                stop_and_join(old);
            }
            let stop = Arc::new(AtomicBool::new(false));
            let alive = Arc::new(AtomicBool::new(false));
            let worker_stop = stop.clone();
            let worker_alive = alive.clone();
            let worker_root = root.to_path_buf();
            let spawned = std::thread::Builder::new()
                .name("lunac-mic-pipeline".to_string())
                .spawn(move || mic_engine_main(worker_root, worker_stop, worker_alive));
            match spawned {
                Ok(join) => {
                    *slot = Some(EngineHandle {
                        root: root.to_path_buf(),
                        signature,
                        stop,
                        alive,
                        join: Some(join),
                        started_at: Instant::now(),
                    });
                }
                Err(error) => {
                    set_engine_error(Some(format!("启动麦道实时线程失败：{error}")));
                    reset_telemetry_idle();
                }
            }
        } else if !want && slot.is_some() {
            if let Some(old) = slot.take() {
                stop_and_join(old);
            }
            reset_telemetry_idle();
        }
    }
}
