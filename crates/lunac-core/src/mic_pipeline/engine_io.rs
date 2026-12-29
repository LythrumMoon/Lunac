// 实时麦道：cpal 采集 -> 降噪/门控 -> 声纹 -> 变声 -> 音效板 -> 虚拟麦/监听
// 本文件承载队列 / 重采样 / 设备解析 / 流构造等管线零件。

use super::*;

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use rodio::cpal;
use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::cpal::{FromSample, Sample, SizedSample};
use tuning_engine::voice_dsp::{MicDspChain, VoiceFxProcessor, VoiceprintGate};
use crate::global_audio;

/// 轻量有界单声道队列：采集回调写入、处理线程消费；输出侧则是处理线程写入、
/// 设备回调消费。回调里只 `try_lock`，绝不阻塞音频线程。
pub(super) struct SampleQueue {
    inner: Mutex<VecDeque<f32>>,
    capacity: usize,
}

impl SampleQueue {
    pub(super) fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            inner: Mutex::new(VecDeque::with_capacity(capacity.min(1 << 15))),
            capacity,
        }
    }

    pub(super) fn push(&self, samples: &[f32]) {
        let Ok(mut queue) = self.inner.try_lock() else {
            return;
        };
        for &sample in samples {
            if !sample.is_finite() {
                continue;
            }
            if queue.len() >= self.capacity {
                queue.pop_front();
            }
            queue.push_back(sample);
        }
    }

    pub(super) fn drain_up_to(&self, max: usize, out: &mut Vec<f32>) {
        if let Ok(mut queue) = self.inner.lock() {
            let take = max.min(queue.len());
            out.extend(queue.drain(..take));
        }
    }

    /// 输出回调取一帧：返回 `(样本, 是否欠载)`。
    fn next_frame(&self) -> (f32, bool) {
        match self.inner.try_lock() {
            Ok(mut queue) => match queue.pop_front() {
                Some(value) => (value, false),
                None => (0.0, true),
            },
            Err(_) => (0.0, false),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.inner.try_lock().map(|queue| queue.len()).unwrap_or(0)
    }
}

/// 单声道线性重采样器（输入速率 -> 输出速率）。
pub(super) struct LinearResampler {
    step: f32,
    pos: f32,
    prev: f32,
    primed: bool,
}

impl LinearResampler {
    pub(super) fn new(in_rate: u32, out_rate: u32) -> Self {
        let step = if out_rate == 0 {
            1.0
        } else {
            in_rate as f32 / out_rate as f32
        };
        Self {
            step: step.clamp(0.05, 20.0),
            pos: 0.0,
            prev: 0.0,
            primed: false,
        }
    }

    pub(super) fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for &sample in input {
            if !self.primed {
                self.prev = sample;
                self.primed = true;
                continue;
            }
            while self.pos < 1.0 {
                out.push(self.prev + (sample - self.prev) * self.pos);
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.prev = sample;
        }
    }
}

pub(super) struct OutputTarget {
    pub(super) queue: Arc<SampleQueue>,
    pub(super) resampler: Option<LinearResampler>,
}

pub(super) fn measure_level_db(samples: &[f32]) -> f32 {
    let mut sum = 0.0_f32;
    let mut count = 0_usize;
    for sample in samples {
        if sample.is_finite() {
            sum += sample * sample;
            count += 1;
        }
    }
    if count == 0 {
        return SILENCE_DB;
    }
    let rms = (sum / count as f32).sqrt();
    let db = 20.0 * rms.max(1e-6).log10();
    db.clamp(SILENCE_DB, 6.0)
}

pub(super) fn smooth_level(prev: f32, next: f32) -> f32 {
    let next = next.clamp(SILENCE_DB, 6.0);
    if next >= prev {
        next
    } else {
        (prev * 0.7 + next * 0.3).clamp(SILENCE_DB, 6.0)
    }
}

pub(super) fn decay_level(prev: f32) -> f32 {
    (prev - 3.0).max(SILENCE_DB)
}

pub(super) fn estimate_latency_ms(in_queue: &SampleQueue, targets: &[OutputTarget], in_rate: u32) -> f32 {
    let queued = in_queue.len()
        + targets
            .iter()
            .map(|target| target.queue.len())
            .max()
            .unwrap_or(0);
    let ms = queued as f32 * 1000.0 / in_rate.max(1) as f32 + MIC_ENGINE_POLL_MS as f32;
    ms.clamp(1.0, 500.0)
}

/// 处理链在「降噪/噪声门/增益」之后要插入的一步。
pub(super) enum PcmStageHook<'a> {
    None,
    Enroll {
        root: &'a Path,
        sample_rate: u32,
    },
    Gate {
        gate: &'a mut VoiceprintGate,
        similarity: f32,
    },
}

/// 单块 PCM 处理：输入电平 → 降噪/噪声门/增益 → （录入或声纹门控）→ 变声 →
/// 音效板混入 → 输出电平。返回 `(输入 dBFS, 输出 dBFS)`。
pub(super) fn process_mic_pcm(
    root: &Path,
    pcm: &mut [f32],
    dsp: &mut MicDspChain,
    fx: &mut VoiceFxProcessor,
    soundboard_gain_db: f32,
    hook: PcmStageHook<'_>,
) -> (f32, f32) {
    let in_db = measure_level_db(pcm);
    for sample in pcm.iter_mut() {
        *sample = dsp.process_sample(*sample);
    }
    match hook {
        PcmStageHook::None => {}
        PcmStageHook::Enroll { root, sample_rate } => {
            feed_enroll_capture(root, pcm, sample_rate);
        }
        PcmStageHook::Gate { gate, similarity } => {
            for sample in pcm.iter_mut() {
                *sample = gate.process_sample(*sample, similarity);
            }
        }
    }
    fx.process(pcm);
    mix_soundboard_into(root, pcm, soundboard_gain_db);
    for sample in pcm.iter_mut() {
        if !sample.is_finite() {
            *sample = 0.0;
        }
    }
    let out_db = measure_level_db(pcm);
    (in_db, out_db)
}

/// 实时线程把降噪后的 PCM 喂给声纹录入会话；采样率不一致且还没攒样本时自动对齐。
pub(super) fn feed_enroll_capture(root: &Path, samples: &[f32], sample_rate: u32) {
    if samples.is_empty() {
        return;
    }
    {
        let mut state = lock_runtime();
        if state.enroll_root.as_deref() != Some(root) || state.enroll_simulated {
            return;
        }
        if state.enroll_samples.is_empty() && state.enroll_sample_rate != sample_rate {
            state.enroll_sample_rate = sample_rate;
        }
    }
    let _ = append_enroll_capture(root, samples, sample_rate);
}

pub(super) fn apply_voice_fx(fx: &mut VoiceFxProcessor, config: &VoiceFxConfig) {
    fx.apply_preset(config.preset);
    if !config.enabled {
        fx.set_enabled(false);
        return;
    }
    fx.set_enabled(true);
    if config.pitch_semitones != 0.0 {
        fx.set_pitch(config.pitch_semitones);
    }
    if config.formant_shift != 0.0 {
        fx.set_formant(config.formant_shift);
    }
    if config.mix > 0.0 {
        fx.set_mix(config.mix);
    }
}

pub(super) fn mic_input_stream_for<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    queue: Arc<SampleQueue>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let stream_config = config.config();
    let channels = config.channels().max(1) as usize;
    device
        .build_input_stream::<T, _, _>(
            &stream_config,
            move |data: &[T], _| {
                let mut mono: Vec<f32> = Vec::with_capacity(data.len() / channels + 1);
                for frame in data.chunks(channels) {
                    let mut sum = 0.0_f32;
                    for sample in frame {
                        sum += f32::from_sample(*sample);
                    }
                    mono.push(sum / frame.len().max(1) as f32);
                }
                queue.push(&mono);
            },
            move |stream_error| {
                telemetry().xruns.fetch_add(1, Ordering::Relaxed);
                set_engine_error(Some(format!("麦克风采集流出错：{stream_error}")));
            },
            None,
        )
        .map_err(|error| format!("打开麦克风采集流失败：{error}"))
}

pub(super) fn build_mic_input_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    queue: Arc<SampleQueue>,
) -> Result<cpal::Stream, String> {
    match config.sample_format() {
        cpal::SampleFormat::F32 => mic_input_stream_for::<f32>(device, config, queue),
        cpal::SampleFormat::F64 => mic_input_stream_for::<f64>(device, config, queue),
        cpal::SampleFormat::I16 => mic_input_stream_for::<i16>(device, config, queue),
        cpal::SampleFormat::I32 => mic_input_stream_for::<i32>(device, config, queue),
        cpal::SampleFormat::I8 => mic_input_stream_for::<i8>(device, config, queue),
        cpal::SampleFormat::U16 => mic_input_stream_for::<u16>(device, config, queue),
        cpal::SampleFormat::U32 => mic_input_stream_for::<u32>(device, config, queue),
        cpal::SampleFormat::U8 => mic_input_stream_for::<u8>(device, config, queue),
        other => Err(format!("不支持的采集样本格式：{other:?}")),
    }
}

pub(super) fn mic_output_stream_for<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    queue: Arc<SampleQueue>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
{
    let stream_config = config.config();
    let channels = config.channels().max(1) as usize;
    device
        .build_output_stream::<T, _, _>(
            &stream_config,
            move |data: &mut [T], _| {
                let mut underruns = 0_u64;
                for frame in data.chunks_mut(channels) {
                    let (value, underrun) = queue.next_frame();
                    if underrun {
                        underruns += 1;
                    }
                    let value = value.clamp(-1.0, 1.0);
                    for slot in frame.iter_mut() {
                        *slot = T::from_sample(value);
                    }
                }
                if underruns > 0 {
                    telemetry().underruns.fetch_add(underruns, Ordering::Relaxed);
                }
            },
            move |stream_error| {
                telemetry().xruns.fetch_add(1, Ordering::Relaxed);
                set_engine_error(Some(format!("麦克风输出流出错：{stream_error}")));
            },
            None,
        )
        .map_err(|error| format!("打开输出流失败：{error}"))
}

pub(super) fn build_mic_output_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    queue: Arc<SampleQueue>,
) -> Result<cpal::Stream, String> {
    match config.sample_format() {
        cpal::SampleFormat::F32 => mic_output_stream_for::<f32>(device, config, queue),
        cpal::SampleFormat::F64 => mic_output_stream_for::<f64>(device, config, queue),
        cpal::SampleFormat::I16 => mic_output_stream_for::<i16>(device, config, queue),
        cpal::SampleFormat::I32 => mic_output_stream_for::<i32>(device, config, queue),
        cpal::SampleFormat::I8 => mic_output_stream_for::<i8>(device, config, queue),
        cpal::SampleFormat::U16 => mic_output_stream_for::<u16>(device, config, queue),
        cpal::SampleFormat::U32 => mic_output_stream_for::<u32>(device, config, queue),
        cpal::SampleFormat::U8 => mic_output_stream_for::<u8>(device, config, queue),
        other => Err(format!("不支持的输出样本格式：{other:?}")),
    }
}

pub(super) fn resolve_mic_input_device(
    host: &cpal::Host,
    wanted: &str,
) -> Result<(cpal::Device, String), String> {
    let wanted = wanted.trim();
    let devices = host
        .input_devices()
        .map_err(|error| format!("枚举麦克风失败：{error}"))?;
    let mut fallback: Option<(cpal::Device, String)> = None;
    for device in devices {
        let (id, name) = device_identity(&device);
        if name.trim().is_empty() || global_audio::is_vbcable_input(&name) {
            continue;
        }
        if wanted.is_empty() {
            if fallback.is_none() {
                fallback = Some((device, name));
            }
            continue;
        }
        if id == wanted || name == wanted {
            return Ok((device, name));
        }
    }
    if wanted.is_empty() {
        if let Some(device) = host.default_input_device() {
            let (_, name) = device_identity(&device);
            if !name.trim().is_empty() && !global_audio::is_vbcable_input(&name) {
                return Ok((device, name));
            }
        }
        if let Some(pair) = fallback {
            return Ok(pair);
        }
        return Err("没有可用的物理麦克风".to_string());
    }
    Err(format!("找不到麦克风：{wanted}"))
}

pub(super) fn resolve_virtual_mic_output(
    host: &cpal::Host,
    wanted: &str,
) -> Result<Option<(cpal::Device, String)>, String> {
    let wanted = wanted.trim();
    let devices = host
        .output_devices()
        .map_err(|error| format!("枚举输出设备失败：{error}"))?;
    let mut auto: Option<(cpal::Device, String)> = None;
    for device in devices {
        let (id, name) = device_identity(&device);
        if name.trim().is_empty()
            || !looks_virtual(&name)
            || is_global_reserved_virtual_output(&name)
        {
            continue;
        }
        if wanted.is_empty() {
            if auto.is_none() {
                auto = Some((device, name));
            }
            continue;
        }
        if id == wanted || name == wanted {
            return Ok(Some((device, name)));
        }
    }
    if wanted.is_empty() {
        return Ok(auto);
    }
    Ok(None)
}

pub(super) fn virtual_mic_output_names(host: &cpal::Host) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(devices) = host.output_devices() {
        for device in devices {
            let (_, name) = device_identity(&device);
            if name.trim().is_empty() || !looks_virtual(&name) {
                continue;
            }
            if is_global_reserved_virtual_output(&name) {
                continue;
            }
            names.push(name);
        }
    }
    names
}

pub(super) fn resolve_monitor_output(host: &cpal::Host) -> Option<(cpal::Device, String)> {
    if let Some(device) = host.default_output_device() {
        let (_, name) = device_identity(&device);
        if !name.trim().is_empty() && !looks_virtual(&name) {
            return Some((device, name));
        }
    }
    let devices = host.output_devices().ok()?;
    for device in devices {
        let (_, name) = device_identity(&device);
        if name.trim().is_empty() || looks_virtual(&name) {
            continue;
        }
        return Some((device, name));
    }
    None
}

pub(super) fn pick_output_config(
    device: &cpal::Device,
    in_rate: u32,
) -> Option<cpal::SupportedStreamConfig> {
    let default = device.default_output_config().ok();
    let ranges: Vec<cpal::SupportedStreamConfigRange> = device
        .supported_output_configs()
        .map(|ranges| ranges.collect())
        .unwrap_or_default();
    for range in &ranges {
        if range.sample_format() == cpal::SampleFormat::F32
            && range.min_sample_rate() <= in_rate
            && in_rate <= range.max_sample_rate()
        {
            return Some(range.clone().with_sample_rate(in_rate));
        }
    }
    default.or_else(|| {
        ranges
            .into_iter()
            .next()
            .map(|range| range.with_sample_rate(range.min_sample_rate()))
    })
}

pub(super) fn attach_output_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    in_rate: u32,
    streams: &mut Vec<cpal::Stream>,
    targets: &mut Vec<OutputTarget>,
) -> Result<(), String> {
    let out_rate = config.sample_rate().max(8_000);
    let queue = Arc::new(SampleQueue::new(out_rate as usize));
    let stream = build_mic_output_stream(device, config, queue.clone())?;
    stream
        .play()
        .map_err(|error| format!("启动输出流失败：{error}"))?;
    streams.push(stream);
    targets.push(OutputTarget {
        queue,
        resampler: if out_rate == in_rate {
            None
        } else {
            Some(LinearResampler::new(in_rate, out_rate))
        },
    });
    Ok(())
}
