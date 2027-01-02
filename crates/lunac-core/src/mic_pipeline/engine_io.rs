// 实时麦道：cpal 采集 -> 降噪/门控 -> 声纹 -> 变声 -> 音效板 -> 虚拟麦/监听
// 本文件承载无锁环形缓冲 / 实时渲染器 / 设备解析 / 流构造等管线零件。

use super::*;

use std::cell::UnsafeCell;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use rodio::cpal;
use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::cpal::{FromSample, Sample, SizedSample};
use tuning_engine::voice_dsp::{MicDspChain, VoiceFxProcessor, VoiceprintGate};
use crate::global_audio;

// ── 输出侧实时参数（与 `global_audio` 的输出回调同一套纪律）─────────────

/// 预缓冲 / PI 目标水线（毫秒）。
const MIC_OUTPUT_TARGET_MS: u32 = 25;
/// 欠载淡出 / 预缓冲淡入的帧数（128 帧约等于 48kHz 下 2.7ms，听不出台阶）。
const MIC_FADE_FRAMES: u32 = 128;
const MIC_FADE_STEP: f32 = 1.0 / MIC_FADE_FRAMES as f32;
/// 步长最大偏移 ±0.5%：听不出音高变化，但足以吸收 ppm 级时钟差。
const MIC_MAX_RATE_NUDGE: f64 = 0.005;
/// 同名采样率下收窄到 ±1500ppm，稳态（死区内 + 整相位）保持精确 1.0 步长直通。
const MIC_SAME_RATE_MAX_RATE_NUDGE: f64 = 0.0015;
const MIC_SAME_RATE_DEADBAND_RATIO: f64 = 0.12;
const MIC_PI_KP: f64 = 0.02;
const MIC_PI_KI: f64 = 0.0005;

fn frames_for_ms(rate: u32, ms: u32) -> usize {
    ((rate as usize).max(1) * ms.max(1) as usize / 1000).max(1)
}

// ── Windows MMCSS「Pro Audio」实时线程优先级 ────────────────────────────
//
// 与 `global_audio` 同款：WASAPI 回调线程默认与普通线程抢 CPU，注册成
// "Pro Audio" 后调度优先级更高、抢占间隔更小。每个流在自己的回调线程首帧
// 注册一次，guard 随上下文活着（drop 时自动还原）。
mod audio_boost {
    /// 已注册的 MMCSS「Pro Audio」线程句柄（drop 时还原）。
    pub struct ProAudioGuard {
        #[cfg(windows)]
        handle: *mut core::ffi::c_void,
    }

    #[cfg(windows)]
    unsafe impl Send for ProAudioGuard {}

    #[cfg(windows)]
    #[link(name = "avrt")]
    extern "system" {
        fn AvSetMmThreadCharacteristicsW(
            task_name: *const u16,
            task_index: *mut u32,
        ) -> *mut core::ffi::c_void;
        fn AvRevertMmThreadCharacteristics(task_handle: *mut core::ffi::c_void) -> i32;
    }

    #[cfg(windows)]
    impl ProAudioGuard {
        pub fn acquire() -> Option<Self> {
            let wide: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
            let mut task_index: u32 = 0;
            let handle = unsafe { AvSetMmThreadCharacteristicsW(wide.as_ptr(), &mut task_index) };
            if handle.is_null() {
                None
            } else {
                Some(Self { handle })
            }
        }
    }

    #[cfg(windows)]
    impl Drop for ProAudioGuard {
        fn drop(&mut self) {
            unsafe {
                AvRevertMmThreadCharacteristics(self.handle);
            }
        }
    }

    #[cfg(not(windows))]
    impl ProAudioGuard {
        pub fn acquire() -> Option<Self> {
            None
        }
    }
}

/// 回调线程首帧注册一次 MMCSS Pro Audio（失败则不重试，绝不阻塞音频线程）。
pub(super) struct RealtimeBoost {
    pub(super) tried: bool,
    pub(super) guard: Option<audio_boost::ProAudioGuard>,
}

impl RealtimeBoost {
    pub(super) fn new() -> Self {
        Self {
            tried: false,
            guard: None,
        }
    }

    pub(super) fn ensure(&mut self) {
        if self.tried {
            return;
        }
        self.tried = true;
        self.guard = audio_boost::ProAudioGuard::acquire();
        #[cfg(windows)]
        if self.guard.is_none() {
            eprintln!("[lunac-mic] MMCSS Pro Audio unavailable on this callback thread, keeping normal priority");
        }
    }
}

// ── 无锁 SPSC 单声道环形缓冲 ───────────────────────────────────────────
//
// 之前采集回调 / 处理线程 / 输出回调共用 `Arc<Mutex<VecDeque<f32>>>`：输出回调
// 一秒 4.8 万次 `try_lock`，撞上处理线程就是一次 xrun（听感上的爆音）。这里是
// 定长 2 的幂次无锁 SPSC 环：构造时一次分配，热路径零堆分配、零锁；读写游标是
// `AtomicUsize`，Acquire/Release 配对保证 slot 可见性。单生产者只推进 `head`；
// 单消费者正常只推进 `tail`；溢出时生产者用 CAS 抢 `tail` 丢最旧数据（这是唯一
// 让生产者碰 `tail` 的地方，消费者用 CAS 循环兼容这种偶发抢占）。
pub(super) struct SampleRing {
    slots: Box<[UnsafeCell<f32>]>,
    mask: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
}

/// 采集回调 → 处理线程的轻量唤醒信号（替代 1ms 忙等循环）。
///
/// 实时音频回调里只用 `try_lock`：拿不到锁就立刻返回（绝不阻塞音频线程），
/// 而处理线程在 `wait_timeout` 睡眠前会复查队列长度，因此不会漏唤醒。
pub(super) struct FrameSignal {
    lock: std::sync::Mutex<u64>,
    cv: std::sync::Condvar,
}

impl FrameSignal {
    pub(super) fn new() -> Self {
        Self {
            lock: std::sync::Mutex::new(0),
            cv: std::sync::Condvar::new(),
        }
    }

    pub(super) fn notify_nonblocking(&self) {
        if let Ok(mut seq) = self.lock.try_lock() {
            *seq = seq.wrapping_add(1);
            self.cv.notify_one();
        }
    }

    pub(super) fn wait_timeout(&self, timeout: std::time::Duration) {
        if let Ok(guard) = self.lock.lock() {
            let _ = self.cv.wait_timeout(guard, timeout);
        }
    }
}

// 安全性：SPSC + Acquire/Release 游标协议保证生产者与消费者不会同时访问同一个 slot。
unsafe impl Sync for SampleRing {}
unsafe impl Send for SampleRing {}

/// 环容量：1 秒音频向上取整到 2 的幂次（48kHz -> 65536 格，256KB），下限 1024。
pub(super) fn ring_capacity(rate: u32) -> usize {
    (rate as usize).next_power_of_two().max(1024)
}

impl SampleRing {
    pub(super) fn with_capacity(capacity: usize) -> Self {
        let capacity = capacity.max(2).next_power_of_two();
        let slots = (0..capacity)
            .map(|_| UnsafeCell::new(0.0f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            slots,
            mask: capacity - 1,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }

    pub(super) fn capacity(&self) -> usize {
        self.slots.len()
    }

    pub(super) fn len(&self) -> usize {
        let head = self.head.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Acquire);
        head.wrapping_sub(tail).min(self.capacity())
    }

    /// 生产者写入一批样本（按空闲空间截断、跳过非有限值），返回实际写入个数。
    pub(super) fn push_slice(&self, data: &[f32]) -> usize {
        let capacity = self.capacity();
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        let free = capacity.saturating_sub(head.wrapping_sub(tail).min(capacity));
        let mut written = 0_usize;
        for &value in data {
            if written >= free {
                break;
            }
            if !value.is_finite() {
                continue;
            }
            // 生产者独占 head + written 这一格：消费者只有 tail < head 才有权读。
            unsafe {
                *self.slots[head.wrapping_add(written) & self.mask].get() = value;
            }
            written += 1;
        }
        if written > 0 {
            self.head.store(head.wrapping_add(written), Ordering::Release);
        }
        written
    }

    /// 推入一批样本；放不下就按「丢最旧」滚动，绝不覆盖消费者还没读到的数据。
    pub(super) fn push_dropping_oldest(&self, data: &[f32]) -> usize {
        if data.is_empty() {
            return 0;
        }
        let capacity = self.capacity();
        // 一批就比整个环还大：只保留这批里最新的尾部。
        let data = if data.len() > capacity {
            &data[data.len() - capacity..]
        } else {
            data
        };
        let queued = self.len();
        let overflow = (queued + data.len()).saturating_sub(capacity);
        if overflow > 0 {
            self.drop_oldest(overflow.min(queued));
        }
        self.push_slice(data)
    }

    /// 生产者丢弃最旧的 `n` 个样本（溢出时用）。
    pub(super) fn drop_oldest(&self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let head = self.head.load(Ordering::Acquire);
        let mut tail = self.tail.load(Ordering::Acquire);
        let mut dropped = 0_usize;
        while dropped < n {
            if head.wrapping_sub(tail) == 0 {
                break;
            }
            match self.tail.compare_exchange_weak(
                tail,
                tail.wrapping_add(1),
                Ordering::Release,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    tail = tail.wrapping_add(1);
                    dropped += 1;
                }
                Err(actual) => tail = actual,
            }
        }
        dropped
    }

    /// 消费者取出队首样本（零锁零分配）。
    pub(super) fn pop(&self) -> Option<f32> {
        loop {
            let tail = self.tail.load(Ordering::Relaxed);
            let head = self.head.load(Ordering::Acquire);
            if tail == head {
                return None;
            }
            // 先读值再 CAS 提交；若期间生产者溢出把这一格丢了（CAS 失败），重试。
            let value = unsafe { *self.slots[tail & self.mask].get() };
            if self
                .tail
                .compare_exchange(tail, tail.wrapping_add(1), Ordering::Release, Ordering::Acquire)
                .is_ok()
            {
                return Some(value);
            }
        }
    }

    /// 窥视队首第 `offset` 个样本（不消费；Hermite 插值要用）。
    pub(super) fn peek(&self, offset: usize) -> Option<f32> {
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Acquire);
        if head.wrapping_sub(tail) <= offset {
            return None;
        }
        Some(unsafe { *self.slots[tail.wrapping_add(offset) & self.mask].get() })
    }

    /// 处理线程取走最多 `max` 个样本（追加进 `out`），返回实际取到的个数。
    pub(super) fn drain_into(&self, max: usize, out: &mut Vec<f32>) -> usize {
        let mut taken = 0_usize;
        while taken < max {
            match self.pop() {
                Some(value) => {
                    out.push(value);
                    taken += 1;
                }
                None => break,
            }
        }
        taken
    }
}

/// 4 点 Catmull-Rom / Hermite 三次插值（`y1` / `y2` 之间，相位 `t` 属于 [0,1)）。
///
/// 线性插值的镜像抑制只有约 -26 dB，分数相位下高频会折返成「电流泛音」；4 点
/// 三次插值旁瓣低得多。`t <= 1e-6` 直接返回 `y1`：稳态零相位零误差直通。
pub(super) fn hermite4(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    if t <= 1e-6 {
        return y1;
    }
    let c0 = y1;
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * t + c2) * t + c1) * t + c0
}

/// 输出回调渲染器：PI 时钟漂移控制 + 4 点 Hermite 三次插值 + 128 帧欠载淡出 /
/// 预缓冲淡入，与 `global_audio` 的输出回调同一套纪律。
///
/// 采集（处理线程）与输出设备不是同一个时钟：不做 ASRC 的话 ppm 级漂移会周期性
/// 顶爆 / 抽干环形缓冲（听感上的电流声）。同名采样率也走这条路，只是步长上限
/// 收窄到 ±1500ppm、死区内保持精确 1.0 步长直通。
pub(super) struct MicOutputRenderer {
    ring: Arc<SampleRing>,
    base_step: f64,
    step: f64,
    /// 采样相位（1.0 = 第一帧把源流第一帧搬进 `prev`）。
    frac: f64,
    /// 上一帧（Hermite 的 `y1`）。
    prev: f32,
    /// 上上一帧（Hermite 的 `y0`）。
    prev2: f32,
    target_frames: usize,
    same_rate: bool,
    /// 预缓冲中：输出静音，直到环里攒够 target。
    priming: bool,
    /// 正在欠载：fade_gain 向 0 走，但不把 `prev` 硬置零。
    starving: bool,
    /// 当前淡入 / 淡出增益（0..1）。
    fade_gain: f32,
    /// PI 积分项。
    pi_integral: f64,
    realtime: RealtimeBoost,
}

impl MicOutputRenderer {
    pub(super) fn new(ring: Arc<SampleRing>, in_rate: u32, out_rate: u32) -> Self {
        let in_rate = in_rate.max(8_000);
        let out_rate = out_rate.max(8_000);
        let base_step = in_rate as f64 / out_rate as f64;
        Self {
            ring,
            base_step,
            step: base_step,
            frac: 1.0,
            prev: 0.0,
            prev2: 0.0,
            target_frames: frames_for_ms(in_rate, MIC_OUTPUT_TARGET_MS),
            same_rate: in_rate == out_rate,
            priming: true,
            starving: false,
            fade_gain: 0.0,
            pi_integral: 0.0,
            realtime: RealtimeBoost::new(),
        }
    }

    /// 每个输出回调开头跑一次：首帧 MMCSS + 按当前填水量更新 PI 步长。
    pub(super) fn begin_callback(&mut self) {
        self.realtime.ensure();
        let fill_frames = self.ring.len();
        let nudge = self.pi_nudge(fill_frames);
        if self.same_rate {
            let error = (fill_frames as f64 - self.target_frames as f64) / self.target_frames as f64;
            // 回调边界上 frac 的稳态值是 1.0（刚好攒够一帧相位）；0 与 1 都是整相位。
            let integer_phase = self.frac < 1e-4 || (self.frac - 1.0).abs() < 1e-4;
            if error.abs() < MIC_SAME_RATE_DEADBAND_RATIO
                && self.pi_integral.abs() < 1e-4
                && integer_phase
            {
                self.step = 1.0;
            } else {
                self.step =
                    1.0 + nudge.clamp(-MIC_SAME_RATE_MAX_RATE_NUDGE, MIC_SAME_RATE_MAX_RATE_NUDGE);
            }
        } else {
            self.step =
                self.base_step * (1.0 + nudge.clamp(-MIC_MAX_RATE_NUDGE, MIC_MAX_RATE_NUDGE));
        }
    }

    /// PI 时钟漂移控制：误差 = `(fill - target) / target`，填充高于目标说明消费太慢，
    /// 要把步长调大一点（多吃一点）；低于目标则相反。
    fn pi_nudge(&mut self, fill_frames: usize) -> f64 {
        if self.target_frames == 0 {
            return 0.0;
        }
        let error = (fill_frames as f64 - self.target_frames as f64) / self.target_frames as f64;
        self.pi_integral =
            (self.pi_integral + error * MIC_PI_KI).clamp(-MIC_MAX_RATE_NUDGE, MIC_MAX_RATE_NUDGE);
        (MIC_PI_KP * error + self.pi_integral).clamp(-MIC_MAX_RATE_NUDGE, MIC_MAX_RATE_NUDGE)
    }

    /// 淡入 / 淡出推进（128 帧走完一程）。
    fn step_fade(&mut self) {
        let target_gain = if self.starving { 0.0 } else { 1.0 };
        if self.fade_gain < target_gain {
            self.fade_gain = (self.fade_gain + MIC_FADE_STEP).min(target_gain);
        } else if self.fade_gain > target_gain {
            self.fade_gain = (self.fade_gain - MIC_FADE_STEP).max(target_gain);
        }
        if self.starving && self.fade_gain <= 0.0 {
            // 已经淡到静音：进入预缓冲，等环里重新攒够 target 再淡入。
            self.priming = true;
        }
    }

    /// 产出下一个单声道输出样本（PI 步进 + Hermite 插值 + 淡入淡出）。
    pub(super) fn next_sample(&mut self) -> f32 {
        if self.priming {
            if self.ring.len() < self.target_frames {
                return 0.0;
            }
            self.priming = false;
        }
        while self.frac >= 1.0 {
            self.frac -= 1.0;
            match self.ring.pop() {
                Some(value) => {
                    self.prev2 = self.prev;
                    self.prev = value;
                    self.starving = false;
                }
                None => {
                    // 欠载：绝不把 prev 硬置零（那是一个 square-wave 台阶）。只把增益
                    // 在 128 帧里平滑拉到 0，攒够 target 后再淡入。
                    if !self.starving {
                        self.starving = true;
                        telemetry().underruns.fetch_add(1, Ordering::Relaxed);
                    }
                    self.frac = 0.0;
                    break;
                }
            }
        }
        self.step_fade();
        let y1 = self.prev;
        let y2 = self.ring.peek(0).unwrap_or(y1);
        let y3 = self.ring.peek(1).unwrap_or(y2);
        let value = hermite4(self.prev2, y1, y2, y3, self.frac as f32);
        (value * self.fade_gain).clamp(-1.0, 1.0)
    }

    /// 填满一个输出回调缓冲（每个声道写同一个单声道样本）。
    pub(super) fn fill<T>(&mut self, data: &mut [T], channels: usize)
    where
        T: SizedSample + FromSample<f32>,
    {
        self.begin_callback();
        let channels = channels.max(1);
        for frame in data.chunks_mut(channels) {
            let value = self.next_sample();
            for slot in frame.iter_mut() {
                *slot = T::from_sample(value);
            }
        }
    }
}

pub(super) struct OutputTarget {
    pub(super) ring: Arc<SampleRing>,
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

pub(super) fn estimate_latency_ms(in_queue: &SampleRing, targets: &[OutputTarget], in_rate: u32) -> f32 {
    let queued = in_queue.len()
        + targets
            .iter()
            .map(|target| target.ring.len())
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

/// 把配置写进实时变声器。
///
/// P0-3：以前 `if config.pitch_semitones != 0.0` / `!= 0.0` / `mix > 0.0` 三道守卫
/// 会把「用户把滑块拉回 0.0」「把干湿比拉到 0.0」直接吞掉 —— 滑块永远归不了零。
/// 现在配置里的三个数值一律如实写入（0.0 也是合法值）。
///
/// `prev` 是上一次已经应用的配置：预设刚切换（`set_voice_fx_config` 只带 `preset`
/// 一项，三个数值还是上一份）时，和上一份相同的字段保留**新预设的默认值**；
/// 相对上一份变过的字段（含改成 0.0）才算用户手动覆盖并如实写入。
pub(super) fn apply_voice_fx(
    fx: &mut VoiceFxProcessor,
    config: &VoiceFxConfig,
    prev: Option<&VoiceFxConfig>,
) {
    fx.apply_preset(config.preset);
    if !config.enabled {
        fx.set_enabled(false);
        return;
    }
    fx.set_enabled(true);
    let switched_from = prev.filter(|previous| previous.preset != config.preset);
    match switched_from {
        None => {
            fx.set_pitch(config.pitch_semitones);
            fx.set_formant(config.formant_shift);
            fx.set_mix(config.mix);
        }
        Some(previous) => {
            if previous.pitch_semitones != config.pitch_semitones {
                fx.set_pitch(config.pitch_semitones);
            }
            if previous.formant_shift != config.formant_shift {
                fx.set_formant(config.formant_shift);
            }
            if previous.mix != config.mix {
                fx.set_mix(config.mix);
            }
        }
    }
}

/// 采集回调独占的上下文：复用同一块批次缓冲 + MMCSS 句柄（热路径零堆分配）。
///
/// 以前每个回调都 `Vec::with_capacity(data.len() / channels + 1)` —— 48kHz / 256
/// 帧下每秒约 190 次堆分配，且发生在实时采集线程上（一次 malloc 撞上全局锁就是
/// 一次 xrun）。复用之后热路径零分配。
struct CaptureContext {
    mono: Vec<f32>,
    realtime: RealtimeBoost,
}

impl CaptureContext {
    fn new() -> Self {
        Self {
            mono: Vec::with_capacity(2048),
            realtime: RealtimeBoost::new(),
        }
    }

    /// 把一批交错样本折叠成单声道推进无锁环；只在首帧注册 MMCSS，之后零系统调用。
    fn ingest<T>(&mut self, data: &[T], channels: usize, ring: &SampleRing, signal: &FrameSignal)
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        self.realtime.ensure();
        let channels = channels.max(1);
        let needed = data.len() / channels + 1;
        self.mono.clear();
        if self.mono.capacity() < needed {
            self.mono.reserve(needed);
        }
        for frame in data.chunks(channels) {
            let mut sum = 0.0_f32;
            for sample in frame {
                sum += f32::from_sample(*sample);
            }
            self.mono.push(sum / frame.len().max(1) as f32);
        }
        ring.push_dropping_oldest(&self.mono);
        signal.notify_nonblocking();
    }
}

pub(super) fn mic_input_stream_for<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    ring: Arc<SampleRing>,
    signal: Arc<FrameSignal>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let stream_config = config.config();
    let channels = config.channels().max(1) as usize;
    let mut capture = CaptureContext::new();
    device
        .build_input_stream::<T, _, _>(
            &stream_config,
            move |data: &[T], _| capture.ingest(data, channels, &ring, &signal),
            move |stream_error| {
                telemetry().xruns.fetch_add(1, Ordering::Relaxed);
                set_engine_error(Some(format!("麦克风输出流出错：{stream_error}")));
            },
            None,
        )
        .map_err(|error| format!("打开麦克风采集流失败：{error}"))
}

pub(super) fn build_mic_input_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    ring: Arc<SampleRing>,
    signal: Arc<FrameSignal>,
) -> Result<cpal::Stream, String> {
    match config.sample_format() {
        cpal::SampleFormat::F32 => mic_input_stream_for::<f32>(device, config, ring, signal),
        cpal::SampleFormat::F64 => mic_input_stream_for::<f64>(device, config, ring, signal),
        cpal::SampleFormat::I16 => mic_input_stream_for::<i16>(device, config, ring, signal),
        cpal::SampleFormat::I32 => mic_input_stream_for::<i32>(device, config, ring, signal),
        cpal::SampleFormat::I8 => mic_input_stream_for::<i8>(device, config, ring, signal),
        cpal::SampleFormat::U16 => mic_input_stream_for::<u16>(device, config, ring, signal),
        cpal::SampleFormat::U32 => mic_input_stream_for::<u32>(device, config, ring, signal),
        cpal::SampleFormat::U8 => mic_input_stream_for::<u8>(device, config, ring, signal),
        other => Err(format!("不支持的采集样本格式：{other:?}")),
    }
}

pub(super) fn mic_output_stream_for<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    in_rate: u32,
    ring: Arc<SampleRing>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
{
    let stream_config = config.config();
    let channels = config.channels().max(1) as usize;
    let mut renderer = MicOutputRenderer::new(ring, in_rate, config.sample_rate());
    device
        .build_output_stream::<T, _, _>(
            &stream_config,
            move |data: &mut [T], _| renderer.fill(data, channels),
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
    in_rate: u32,
    ring: Arc<SampleRing>,
) -> Result<cpal::Stream, String> {
    match config.sample_format() {
        cpal::SampleFormat::F32 => mic_output_stream_for::<f32>(device, config, in_rate, ring),
        cpal::SampleFormat::F64 => mic_output_stream_for::<f64>(device, config, in_rate, ring),
        cpal::SampleFormat::I16 => mic_output_stream_for::<i16>(device, config, in_rate, ring),
        cpal::SampleFormat::I32 => mic_output_stream_for::<i32>(device, config, in_rate, ring),
        cpal::SampleFormat::I8 => mic_output_stream_for::<i8>(device, config, in_rate, ring),
        cpal::SampleFormat::U16 => mic_output_stream_for::<u16>(device, config, in_rate, ring),
        cpal::SampleFormat::U32 => mic_output_stream_for::<u32>(device, config, in_rate, ring),
        cpal::SampleFormat::U8 => mic_output_stream_for::<u8>(device, config, in_rate, ring),
        other => Err(format!("不支持的输出样本格式：{other:?}")),
    }
}

pub(super) fn resolve_mic_input_device(
    host: &cpal::Host,
    wanted: &str,
) -> Result<(cpal::Device, String), String> {
    let wanted = wanted.trim();
    let wanted_lower = wanted.to_ascii_lowercase();
    let devices = host
        .input_devices()
        .map_err(|error| format!("枚举麦克风失败：{error}"))?;
    let mut fallback: Option<(cpal::Device, String)> = None;
    let mut fuzzy: Option<(cpal::Device, String)> = None;
    for device in devices {
        let (id, name) = device_identity(&device);
        if name.trim().is_empty() || global_audio::is_vbcable_input(&name) {
            continue;
        }
        if fallback.is_none() {
            // 先留着第一个物理麦作为最后兜底（仅当 wanted 为空或模糊未命中时用）。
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
        let name_lower = name.to_ascii_lowercase();
        let id_lower = id.to_ascii_lowercase();
        if fuzzy.is_none()
            && (name_lower == wanted_lower
                || id_lower == wanted_lower
                || name_lower.contains(&wanted_lower)
                || wanted_lower.contains(&name_lower))
        {
            fuzzy = Some((device, name));
            continue;
        }
        if fallback.is_none() {
            fallback = Some((device, name));
        }
    }
    if let Some(pair) = fuzzy {
        return Ok(pair);
    }
    if let Some(device) = host.default_input_device() {
        let (_, name) = device_identity(&device);
        if !name.trim().is_empty() && !global_audio::is_vbcable_input(&name) {
            if wanted.is_empty() {
                return Ok((device, name));
            }
            // 用户指定的旧 GUID 失效（例如重启/换 USB 口）时自动降级到默认物理麦，不再彻底失声。
            eprintln!("[lunac-mic] 未精确找到麦克风 `{wanted}`，自动回退默认物理麦 `{name}`");
            return Ok((device, name));
        }
    }
    if let Some(pair) = fallback {
        return Ok(pair);
    }
    Err(if wanted.is_empty() {
        "没有可用的物理麦克风".to_string()
    } else {
        format!("找不到麦克风：{wanted}（请确认物理麦克风已在 Windows 声音设置中启用）")
    })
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
    let ring = Arc::new(SampleRing::with_capacity(ring_capacity(out_rate)));
    let stream = build_mic_output_stream(device, config, in_rate, ring.clone())?;
    stream
        .play()
        .map_err(|error| format!("启动输出流失败：{error}"))?;
    streams.push(stream);
    targets.push(OutputTarget { ring });
    Ok(())
}
