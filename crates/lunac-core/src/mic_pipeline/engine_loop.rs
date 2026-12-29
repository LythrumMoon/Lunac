// 实时麦道：处理循环（run_mic_engine）与引擎线程生命周期同步。

use super::*;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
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
    let mic_config = load_mic(root);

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
    let in_queue = Arc::new(SampleQueue::new(in_rate as usize));
    let input_stream = match build_mic_input_stream(&input_device, &input_config, in_queue.clone()) {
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
    if load_voice_fx(root).monitor_local {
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
    apply_voice_fx(&mut fx, &load_voice_fx(root));
    let mut voiceprint = load_voiceprint(root);
    let mut gate = VoiceprintGate::new(
        voiceprint.config.mode,
        voiceprint.config.threshold,
        in_rate as f32,
    );

    let mut chunk: Vec<f32> = Vec::with_capacity(2048);
    let mut resampled: Vec<f32> = Vec::with_capacity(2048);
    let mut sim_window: Vec<f32> = Vec::new();
    let sim_window_len = (in_rate as usize / 2).max(1024);
    let mut similarity = 0.0_f32;
    let mut in_level = SILENCE_DB;
    let mut out_level = SILENCE_DB;
    let mut epoch = u64::MAX;

    while !stop.load(Ordering::SeqCst) {
        let current_epoch = CONFIG_EPOCH.load(Ordering::SeqCst);
        if current_epoch != epoch {
            epoch = current_epoch;
            let mic = load_mic(root);
            dsp.set_config(MicDspConfig {
                denoise_level: mic.denoise_level,
                noise_gate_db: mic.noise_gate_db,
                gain_db: mic.gain_db,
            });
            apply_voice_fx(&mut fx, &load_voice_fx(root));
            voiceprint = load_voiceprint(root);
            gate.set_mode(voiceprint.config.mode);
            gate.set_threshold(voiceprint.config.threshold);
        }

        chunk.clear();
        in_queue.drain_up_to(1024, &mut chunk);
        if chunk.is_empty() {
            in_level = decay_level(in_level);
            out_level = decay_level(out_level);
            publish_mic_levels(
                in_level,
                out_level,
                estimate_latency_ms(&in_queue, &targets, in_rate),
            );
            std::thread::sleep(Duration::from_millis(MIC_ENGINE_POLL_MS));
            continue;
        }
        let drained = chunk.len();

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
        let mix_gain = lock_runtime().mix_gain_db;
        let (in_db, out_db) = process_mic_pcm(root, &mut chunk, &mut dsp, &mut fx, mix_gain, hook);
        in_level = smooth_level(in_level, in_db);
        out_level = smooth_level(out_level, out_db);
        publish_mic_levels(
            in_level,
            out_level,
            estimate_latency_ms(&in_queue, &targets, in_rate),
        );

        for target in targets.iter_mut() {
            resampled.clear();
            match target.resampler.as_mut() {
                Some(resampler) => resampler.process(&chunk, &mut resampled),
                None => resampled.extend_from_slice(&chunk),
            }
            target.queue.push(&resampled);
        }
        if drained < 128 {
            std::thread::sleep(Duration::from_millis(1));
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

fn engine_signature(root: &Path) -> String {
    let mic = load_mic(root);
    let fx = load_voice_fx(root);
    format!(
        "{}|{}|{}",
        mic.input_device, mic.virtual_output_device, fx.monitor_local
    )
}

fn mic_engine_desired(root: &Path) -> bool {
    if load_mic(root).enabled {
        return true;
    }
    if load_voice_fx(root).monitor_local {
        return true;
    }
    let state = lock_runtime();
    state.enroll_root.as_deref() == Some(root) && !state.enroll_simulated
}

/// 单调度入口：按当前配置决定实时麦道线程的启动 / 重启 / 关闭。
///
/// 关闭态不保留任何线程与 cpal 流（0% CPU）。调用方不得持有 `runtime` 锁。
pub(super) fn sync_mic_engine(root: &Path) {
    let want = mic_engine_desired(root);
    let signature = engine_signature(root);
    let mut detached: Option<std::thread::JoinHandle<()>> = None;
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
            if let Some(mut old) = slot.take() {
                old.stop.store(true, Ordering::SeqCst);
                detached = old.join.take();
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
            if let Some(mut old) = slot.take() {
                old.stop.store(true, Ordering::SeqCst);
                detached = old.join.take();
            }
            reset_telemetry_idle();
        }
    }
    // 旧线程看到 stop 后会在一个轮询周期内退出并释放 cpal 流；这里不阻塞调用方。
    drop(detached);
}
