//! WASAPI 回调线程：MMCSS 提权、输入 / 输出处理回调与流构造。
//!
//! 切片 C5：由 `global_audio.rs` 原样拆出，逻辑与常量一字未改。

use super::*;

// ── Windows MMCSS「Pro Audio」实时线程优先级 ────────────────────────────
//
// WASAPI 回调线程默认与普通线程抢 CPU。MMCSS（Multimedia Class Scheduler）
// 会给注册成 "Pro Audio" 的线程更高的调度优先级与更小的调度间隔；不注册的话，
// 编译器 / 浏览器瞬时吃满 CPU 时回环就会欠载爆音。每个流在自己的回调线程首帧
// 注册一次，guard 随 handler 活着（drop 时自动还原）。
pub(super) mod audio_boost {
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

// ── Windows 1ms 系统时钟精度 ─────────────────────────────────────────
//
// Windows 默认系统定时器粒度是 15.6ms：WASAPI 共享模式小包回调（5.3ms / 10ms 周期）
// 在这种粒度下会被成组地延迟唤醒，缓冲被周期性抽干 -> 电流声 / 断流。
// `timeBeginPeriod(1)` 把全局定时器粒度提到 1ms（VoiceMeeter / 专业音频软件的常规做法），
// 用 RAII 守卫在音频桥存活期间自动持有，析构时 `timeEndPeriod(1)` 归还，绝不泄漏。
pub(super) struct TimerResolutionGuard {
    #[cfg(windows)]
    active: bool,
}

#[cfg(windows)]
#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(u_period: u32) -> u32;
    fn timeEndPeriod(u_period: u32) -> u32;
}

impl TimerResolutionGuard {
    pub(super) fn acquire() -> Self {
        #[cfg(windows)]
        {
            // TIMERR_NOERROR == 0；失败时按原样继续，不阻塞起桥。
            let active = unsafe { timeBeginPeriod(1) } == 0;
            if !active {
                eprintln!("[global-audio] timeBeginPeriod(1) failed, keeping default 15.6ms timer");
            }
            Self { active }
        }
        #[cfg(not(windows))]
        {
            Self {}
        }
    }
}

#[cfg(windows)]
impl Drop for TimerResolutionGuard {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                timeEndPeriod(1);
            }
        }
    }
}

/// 回调线程首帧注册一次 MMCSS Pro Audio（失败则不重试，不阻塞音频线程）。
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
            eprintln!("[global-audio] MMCSS Pro Audio unavailable on this callback thread, keeping normal priority");
        }
    }
}

// ── 名称匹配（纯函数，便于单测）────────────────────────────────────

pub(super) struct InputHandler {
    pub(super) dsp: DspState,
    pub(super) telemetry: Arc<Telemetry>,
    pub(super) realtime: RealtimeBoost,
}

impl InputHandler {
    pub(super) fn on_data<T>(&mut self, data: &[T])
    where
        T: Copy,
        f32: FromSample<T>,
    {
        // 首帧在真正的采集回调线程上注册一次 MMCSS Pro Audio。
        self.realtime.ensure();
        self.telemetry
            .input_callbacks
            .fetch_add(1, Ordering::Relaxed);
        // 每个回调只碰一次版本号 / 只写一次无锁环形缓冲：0 锁竞争。
        self.dsp.retune();
        // 复用批次缓冲：热路径不分配（见 `DspState::batch`）。
        let mut batch = std::mem::take(&mut self.dsp.batch);
        batch.clear();
        batch.reserve(data.len());
        for sample in data {
            let value: f32 = f32::from_sample(*sample);
            self.dsp.frame.push(value as f64);
            if self.dsp.frame.len() >= self.dsp.channels {
                self.dsp.flush_frame_into(&mut batch);
            }
        }
        if batch.is_empty() {
            self.dsp.batch = batch;
            return;
        }
        push_frames_frame_aligned(
            &self.dsp.fifo,
            &batch,
            self.dsp.max_samples,
            self.dsp.out_channels,
        );
        self.dsp.batch = batch;
    }
}

/// 极轻量的 PI 时钟漂移控制器。
///
/// 误差定义成 `(fill - target) / target`：填充高于目标说明消费太慢，需要把步长
/// 调**大**一点（多吃一点）；低于目标则相反。输出永远夹在 ±0.5% 内，听不出音高变化，
/// 但足以吸收 VB-Cable 与物理 DAC 之间 ppm 级的时钟差。
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct PiController {
    pub(super) integral: f64,
}

impl PiController {
    pub(super) fn nudge(&mut self, fill_frames: f64, target_frames: usize) -> f64 {
        if target_frames == 0 {
            return 0.0;
        }
        let error = (fill_frames - target_frames as f64) / target_frames as f64;
        self.integral =
            (self.integral + error * PI_KI).clamp(-MAX_RATE_NUDGE, MAX_RATE_NUDGE);
        (PI_KP * error + self.integral).clamp(-MAX_RATE_NUDGE, MAX_RATE_NUDGE)
    }
}

/// 自适应抖动水线（仅低延迟档生效）：14ms 起步，欠载 +2ms（封顶 22ms），
/// 连续 10 秒 0 欠载再 -1ms 缓慢回调到 14ms。
#[derive(Debug, Clone, Copy)]
pub(super) struct AdaptiveJitter {
    pub(super) enabled: bool,
    pub(super) target_ms: u32,
    pub(super) floor_ms: u32,
    pub(super) ceil_ms: u32,
    pub(super) rate: u32,
    pub(super) last_underruns: u64,
    pub(super) stable: Duration,
}

impl AdaptiveJitter {
    pub(super) fn new(profile: &str, rate: u32, underruns: u64) -> Self {
        let low = normalize_buffer_profile(profile) == PROFILE_LOW_LATENCY;
        Self {
            enabled: low,
            target_ms: if low { LOW_LATENCY_TARGET_MS } else { STANDARD_TARGET_MS },
            floor_ms: if low { LOW_LATENCY_TARGET_MS } else { STANDARD_TARGET_MS },
            ceil_ms: if low { LOW_LATENCY_MAX_TARGET_MS } else { STANDARD_TARGET_MS },
            rate: rate.max(1),
            last_underruns: underruns,
            stable: Duration::ZERO,
        }
    }

    /// 按实际协商到的缓冲包型校准低延迟档水线：
    /// 定长小包（约 5.3ms）成功 -> 15ms 起步 / 封顶 24ms；
    /// 回退系统默认缓冲（10ms 共享周期）-> 18ms 起步 / 封顶 28ms。
    /// 标准档不参与自适应，保持原样。
    pub(super) fn apply_packet_mode(&mut self, fixed_small_packet: bool) {
        if !self.enabled {
            return;
        }
        let (floor_ms, ceil_ms) = if fixed_small_packet {
            (LOW_LATENCY_FIXED_FLOOR_MS, LOW_LATENCY_FIXED_CEIL_MS)
        } else {
            (LOW_LATENCY_DEFAULT_FLOOR_MS, LOW_LATENCY_DEFAULT_CEIL_MS)
        };
        self.floor_ms = floor_ms;
        self.ceil_ms = ceil_ms;
        self.target_ms = floor_ms;
        self.stable = Duration::ZERO;
    }

    pub(super) fn target_frames(&self) -> usize {
        frames_for_ms(self.rate, self.target_ms)
    }

    /// 观察一次输出回调：欠载立刻抬高水线，稳定足够久才慢慢降回去。返回水线是否变化。
    pub(super) fn observe(&mut self, underruns_total: u64, elapsed: Duration) -> bool {
        if !self.enabled {
            return false;
        }
        let delta = underruns_total.saturating_sub(self.last_underruns);
        self.last_underruns = underruns_total;
        if delta > 0 {
            let before = self.target_ms;
            self.target_ms = (self.target_ms
                + JITTER_STEP_UP_MS * delta.min(8) as u32)
                .min(self.ceil_ms);
            self.stable = Duration::ZERO;
            return self.target_ms != before;
        }
        if self.target_ms > self.floor_ms {
            self.stable += elapsed;
            if self.stable >= JITTER_STABLE_WINDOW {
                self.target_ms = (self.target_ms - JITTER_STEP_DOWN_MS).max(self.floor_ms);
                self.stable = Duration::ZERO;
                return true;
            }
        } else {
            self.stable = Duration::ZERO;
        }
        false
    }
}

/// 4 点 Catmull-Rom / Hermite 三次插值（`y1` / `y2` 之间，相位 `t ∈ [0,1)`）。
///
/// 线性插值的镜像抑制只有约 -26 dB，分数相位下高频会折返成「电流泛音」；
/// 4 点三次插值的旁瓣低得多。`t <= 1e-6` 直接返回 `y1`：稳态零相位零误差直通。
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

/// 输出端透明软限幅（非硬削波）。
///
/// 膝部阈值 `KNEE = 0.92`：
///   · `|x| <= 0.92`：严格原样返回 `x`（零染色、零失真）；
///   · `|x| >  0.92`：用平滑 `tanh` 膝部过渡到 ±1.0 渐近线，永不硬削波，
///     因此大动态峰值不会凭空造出奇次谐波（泛音失真）。
#[inline]
pub(super) fn soft_limit(sample: f32) -> f32 {
    const KNEE: f32 = 0.92;
    const CEIL: f32 = 0.999;
    let magnitude = sample.abs();
    if magnitude <= KNEE {
        return sample;
    }
    let headroom = CEIL - KNEE;
    let excess = ((magnitude - KNEE) / headroom).tanh();
    sample.signum() * (KNEE + headroom * excess)
}

pub(super) struct OutputHandler {
    pub(super) fifo: Fifo,
    pub(super) out_channels: usize,
    /// 上一帧（`y1`）。
    pub(super) prev: Vec<f32>,
    /// 上上一帧（`y0`；与 `prev` 同长，`new()` 里一次性分配，热路径零分配）。
    pub(super) prev2: Vec<f32>,
    pub(super) frac: f64,
    pub(super) base_step: f64,
    pub(super) step: f64,
    pub(super) in_rate: u32,
    pub(super) target_frames: usize,
    /// 采集与播放采样率相等：仍走 PI + 三次插值（时钟漂移补偿），只是步长上限
    /// 收窄到 `SAME_RATE_MAX_RATE_NUDGE`、死区内保持 1.0 步长直通。
    pub(super) same_rate: bool,
    /// 预缓冲中：输出静音，直到环形缓冲达到 target。
    pub(super) priming: bool,
    /// 当前淡入 / 淡出增益（0..1）。
    pub(super) fade_gain: f32,
    /// 正在欠载：fade_gain 向 0 走，但不把 `prev` 硬置零。
    pub(super) starving: bool,
    pub(super) pi: PiController,
    /// 平滑后的填充水位（帧）：滤掉 10ms 回调突发锯齿，只把长期晶振漂移喂给 PI。
    pub(super) smoothed_fill: f64,
    pub(super) jitter: AdaptiveJitter,
    pub(super) last_tick: Instant,
    pub(super) realtime: RealtimeBoost,
    pub(super) telemetry: Arc<Telemetry>,
}

impl OutputHandler {
    pub(super) fn new(
        fifo: Fifo,
        out_channels: usize,
        in_rate: u32,
        out_rate: u32,
        target_frames: usize,
        profile: &str,
        telemetry: Arc<Telemetry>,
    ) -> Self {
        let rate_known = in_rate > 0 && out_rate > 0;
        let base_step = if rate_known {
            in_rate as f64 / out_rate as f64
        } else {
            1.0
        };
        let initial_underruns = telemetry.underrun_count.load(Ordering::Relaxed);
        Self {
            fifo,
            out_channels: out_channels.max(1),
            prev: vec![0.0; out_channels.max(1)],
            prev2: vec![0.0; out_channels.max(1)],
            // 1.0 = 第一帧先把源流的第一帧搬进 `prev`。
            frac: 1.0,
            base_step,
            step: base_step,
            in_rate: in_rate.max(1),
            target_frames: target_frames.max(1),
            same_rate: rate_known && in_rate == out_rate,
            priming: true,
            fade_gain: 0.0,
            starving: false,
            pi: PiController::default(),
            smoothed_fill: target_frames.max(1) as f64,
            jitter: AdaptiveJitter::new(profile, in_rate, initial_underruns),
            last_tick: Instant::now(),
            realtime: RealtimeBoost::new(),
            telemetry,
        }
    }

    /// 依据采集 / 输出流是否真的以定长小包打开，校准低延迟档自适应水线。
    pub(super) fn apply_packet_mode(mut self, fixed_small_packet: bool) -> Self {
        self.jitter.apply_packet_mode(fixed_small_packet);
        self.target_frames = self.jitter.target_frames().max(1);
        self
    }

    /// 每个输出回调开头跑一次：首帧 MMCSS + 自适应水线更新。
    pub(super) fn begin_callback(&mut self) {
        self.realtime.ensure();
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;
        let underruns = self.telemetry.underrun_count.load(Ordering::Relaxed);
        if self.jitter.observe(underruns, elapsed) {
            self.target_frames = self.jitter.target_frames().max(1);
        }
        let fill_frames = self.fifo.len() / self.out_channels;
        let latency_x10 = (fill_frames as u64)
            .saturating_mul(10_000)
            .saturating_div(self.in_rate.max(1) as u64);
        self.telemetry
            .latency_ms_x10
            .store(latency_x10, Ordering::Relaxed);
    }

    /// 淡入 / 淡出推进。
    pub(super) fn step_fade(&mut self) {
        let target_gain = if self.starving { 0.0 } else { 1.0 };
        if self.fade_gain < target_gain {
            self.fade_gain = (self.fade_gain + FADE_STEP).min(target_gain);
        } else if self.fade_gain > target_gain {
            self.fade_gain = (self.fade_gain - FADE_STEP).max(target_gain);
        }
        if self.starving && self.fade_gain <= 0.0 {
            // 已经淡到静音：进入预缓冲，等 ring 重新攒够 target 再淡入。
            self.priming = true;
        }
    }

    /// PI 时钟漂移补偿 + 4 点 Hermite 三次插值。
    ///
    /// 同名采样率也走这条路：两边不是同一个时钟，跳过 ASRC 会被 ppm 级漂移
    /// 周期性顶爆 / 抽干环形缓冲（电流声）。同速率下步长上限收窄到 ±1500 ppm，
    /// 且稳态（死区内 + 积分归零 + 整相位）保持精确 1.0 步长直通。
    pub(super) fn fill<T>(&mut self, data: &mut [T])
    where
        T: SizedSample + FromSample<f32>,
    {
        self.begin_callback();
        let channels = self.out_channels;
        let fifo = Arc::clone(&self.fifo);

        // 每个输出回调只更新一次 PI，并且只喂经过 EMA 平滑后的长期填充水位：
        // 彻底滤除 10ms 采集突发与输出拉取之间的锯齿震荡，避免把回调拍频放大成
        // 50–100Hz FM 电音调制。
        let fill_frames = fifo.len() / channels;
        if !self.priming {
            self.smoothed_fill +=
                FILL_EMA_ALPHA * (fill_frames as f64 - self.smoothed_fill);
        } else {
            self.smoothed_fill = self.target_frames as f64;
        }
        let nudge = self.pi.nudge(self.smoothed_fill, self.target_frames);
        if self.same_rate {
            let error = (self.smoothed_fill - self.target_frames as f64)
                / self.target_frames as f64;
            let integer_phase = self.frac < 1e-4 || (self.frac - 1.0).abs() < 1e-4;
            if error.abs() < SAME_RATE_DEADBAND_RATIO && self.pi.integral.abs() < 5e-5 {
                if integer_phase {
                    self.step = 1.0;
                    self.frac = if self.frac < 0.5 { 0.0 } else { 1.0 };
                } else {
                    let pull = if self.frac > 0.5 { 1e-4 } else { -1e-4 };
                    self.step = 1.0 + pull;
                }
            } else {
                let clamped = nudge.clamp(
                    -SAME_RATE_MAX_RATE_NUDGE,
                    SAME_RATE_MAX_RATE_NUDGE,
                );
                self.step = 1.0 + clamped;
            }
        } else {
            self.step = self.base_step * (1.0 + nudge.clamp(-MAX_RATE_NUDGE, MAX_RATE_NUDGE));
        }

        for frame in data.chunks_mut(channels) {
            if self.priming {
                if fifo.len() / channels < self.target_frames {
                    for slot in frame.iter_mut() {
                        *slot = T::from_sample(0.0f32);
                    }
                    continue;
                }
                self.priming = false;
                self.smoothed_fill = (fifo.len() / channels) as f64;
            }

            while self.frac >= 1.0 {
                self.frac -= 1.0;
                if fifo.len() >= channels {
                    self.prev2.copy_from_slice(&self.prev);
                    for slot in self.prev.iter_mut() {
                        *slot = fifo.pop().unwrap_or(0.0);
                    }
                    self.starving = false;
                } else {
                    // 欠载：绝不把 prev 硬置零（那是一个 square-wave 台阶）。
                    // 只把增益在 128 帧里平滑拉到 0，攒够 target 后再淡入。
                    if !self.starving {
                        self.starving = true;
                        self.telemetry
                            .underrun_count
                            .fetch_add(1, Ordering::Relaxed);
                    }
                    self.frac = 0.0;
                    break;
                }
            }

            self.step_fade();

            for (index, slot) in frame.iter_mut().enumerate() {
                let channel = index % channels;
                let y0 = self.prev2[channel];
                let y1 = self.prev[channel];
                let y2 = fifo.peek(channel).unwrap_or(y1);
                let y3 = fifo.peek(channels + channel).unwrap_or(y2);
                let value = hermite4(y0, y1, y2, y3, self.frac as f32);
                *slot = T::from_sample(soft_limit(value * self.fade_gain));
            }
            self.frac += self.step;
        }
    }
}

pub(super) fn set_stream_error(error: &Arc<Mutex<Option<String>>>, message: String) {
    if let Ok(mut slot) = error.lock() {
        *slot = Some(message);
    }
}

pub(super) fn choose_output_config(
    device: &cpal::Device,
    input_rate: u32,
) -> Option<cpal::SupportedStreamConfig> {
    let default = device.default_output_config().ok();
    let default_is_f32_stereo = default
        .as_ref()
        .is_some_and(|cfg| cfg.sample_format() == cpal::SampleFormat::F32 && cfg.channels() == 2);
    // 系统默认就是 F32 立体声且采样率刚好匹配：最省事、路径最短。
    if let Some(cfg) = default.as_ref() {
        if default_is_f32_stereo && cfg.sample_rate() == input_rate {
            return Some(cfg.clone());
        }
    }

    let ranges: Vec<cpal::SupportedStreamConfigRange> =
        match device.supported_output_configs() {
            Ok(ranges) => ranges.collect(),
            Err(_) => return default,
        };
    // 先按「输入采样率 + F32 + 立体声」精确命中 —— 这样桥内通常不需要重采样。
    for range in &ranges {
        if range.sample_format() == cpal::SampleFormat::F32
            && range.channels() == 2
            && range.min_sample_rate() <= input_rate
            && input_rate <= range.max_sample_rate()
        {
            return Some(range.clone().with_sample_rate(input_rate));
        }
    }
    // 仍未命中：如果系统默认本来就是 F32 立体声，尊重它（采样率交给 ASRC）。
    if default_is_f32_stereo {
        return default;
    }
    // 再退一步：任意 F32 声道数（仍要求能用输入采样率）。
    for range in &ranges {
        if range.sample_format() == cpal::SampleFormat::F32
            && range.min_sample_rate() <= input_rate
            && input_rate <= range.max_sample_rate()
        {
            return Some(range.clone().with_sample_rate(input_rate));
        }
    }
    // 最后才是任意可用格式 / 任意采样率。
    for range in &ranges {
        if range.min_sample_rate() <= input_rate && input_rate <= range.max_sample_rate() {
            return Some(range.clone().with_sample_rate(input_rate));
        }
    }
    default
}

/// 低延迟档定长小包大小：约 5.3ms，取 2 的幂次帧数。
///
/// 48kHz -> 256 帧、96kHz -> 512 帧（44.1kHz -> 256 帧，约 5.8ms）。
pub(super) fn low_latency_packet_frames(rate: u32) -> u32 {
    let rate = rate.max(1) as u64;
    let estimated = ((rate * 53 + 5_000) / 10_000) as u32;
    estimated.max(1).next_power_of_two()
}

/// 驱动声明的缓冲范围是否允许 `frames` 的定长缓冲；`Unknown` 视为允许（打开失败会再回退）。
pub(super) fn buffer_size_supported(
    config: &cpal::SupportedStreamConfig,
    frames: u32,
) -> bool {
    match config.buffer_size() {
        cpal::SupportedBufferSize::Range { min, max } => frames >= *min && frames <= *max,
        cpal::SupportedBufferSize::Unknown => true,
    }
}

/// 选择采集配置：`prefer_multichannel`（连接的是 CABLE In 16ch / 多声道虚拟声卡）且
/// 采集设备支持 8 声道（7.1）F32 时优先 8ch 采集，否则回退默认输入配置。
pub(super) fn choose_input_config(
    device: &cpal::Device,
    prefer_multichannel: bool,
) -> Result<cpal::SupportedStreamConfig, String> {
    let default = device
        .default_input_config()
        .map_err(|e| format!("读取采集设备格式失败：{e}"))?;
    if !prefer_multichannel {
        return Ok(default);
    }
    let ranges = match device.supported_input_configs() {
        Ok(ranges) => ranges,
        Err(_) => return Ok(default),
    };
    let default_rate = default.sample_rate();
    let mut fallback_8ch = None;
    for range in ranges {
        if range.sample_format() != cpal::SampleFormat::F32 || range.channels() != 8 {
            continue;
        }
        // 与默认配置同采样率最省事（桥内通常不用跨率重采样）。
        if range.min_sample_rate() <= default_rate && default_rate <= range.max_sample_rate() {
            return Ok(range.with_sample_rate(default_rate));
        }
        if fallback_8ch.is_none() {
            let rate = default_rate.clamp(range.min_sample_rate(), range.max_sample_rate());
            fallback_8ch = Some(range.with_sample_rate(rate));
        }
    }
    Ok(fallback_8ch.unwrap_or(default))
}

pub(super) fn input_stream_for<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    mut handler: InputHandler,
    restart: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    buffer_size: cpal::BufferSize,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let mut stream_config = config.config();
    stream_config.buffer_size = buffer_size;
    let error_slot = error.clone();
    device
        .build_input_stream::<T, _, _>(
            &stream_config,
            move |data, _| handler.on_data(data),
            move |stream_error| {
                set_stream_error(&error_slot, format!("采集流出错：{stream_error}"));
                // 只请求重连，不动全局 stop —— 用户没喊停就继续恢复。
                restart.store(true, Ordering::SeqCst);
            },
            None,
        )
        .map_err(|e| format!("打开采集流失败：{e}"))
}

pub(super) fn build_input_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    handler: InputHandler,
    restart: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    buffer_size: cpal::BufferSize,
) -> Result<cpal::Stream, String> {
    match config.sample_format() {
        cpal::SampleFormat::F32 => {
            input_stream_for::<f32>(device, config, handler, restart, error, buffer_size)
        }
        cpal::SampleFormat::F64 => {
            input_stream_for::<f64>(device, config, handler, restart, error, buffer_size)
        }
        cpal::SampleFormat::I16 => {
            input_stream_for::<i16>(device, config, handler, restart, error, buffer_size)
        }
        cpal::SampleFormat::I32 => {
            input_stream_for::<i32>(device, config, handler, restart, error, buffer_size)
        }
        cpal::SampleFormat::I8 => {
            input_stream_for::<i8>(device, config, handler, restart, error, buffer_size)
        }
        cpal::SampleFormat::U16 => {
            input_stream_for::<u16>(device, config, handler, restart, error, buffer_size)
        }
        cpal::SampleFormat::U32 => {
            input_stream_for::<u32>(device, config, handler, restart, error, buffer_size)
        }
        cpal::SampleFormat::U8 => {
            input_stream_for::<u8>(device, config, handler, restart, error, buffer_size)
        }
        other => Err(format!("不支持的采集样本格式：{other:?}")),
    }
}

pub(super) fn output_stream_for<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    mut handler: OutputHandler,
    restart: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    buffer_size: cpal::BufferSize,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
{
    let mut stream_config = config.config();
    stream_config.buffer_size = buffer_size;
    let error_slot = error.clone();
    device
        .build_output_stream::<T, _, _>(
            &stream_config,
            move |data, _| handler.fill(data),
            move |stream_error| {
                set_stream_error(&error_slot, format!("输出流出错：{stream_error}"));
                restart.store(true, Ordering::SeqCst);
            },
            None,
        )
        .map_err(|e| format!("打开输出流失败：{e}"))
}

pub(super) fn build_output_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    handler: OutputHandler,
    restart: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    buffer_size: cpal::BufferSize,
) -> Result<cpal::Stream, String> {
    match config.sample_format() {
        cpal::SampleFormat::F32 => {
            output_stream_for::<f32>(device, config, handler, restart, error, buffer_size)
        }
        cpal::SampleFormat::F64 => {
            output_stream_for::<f64>(device, config, handler, restart, error, buffer_size)
        }
        cpal::SampleFormat::I16 => {
            output_stream_for::<i16>(device, config, handler, restart, error, buffer_size)
        }
        cpal::SampleFormat::I32 => {
            output_stream_for::<i32>(device, config, handler, restart, error, buffer_size)
        }
        cpal::SampleFormat::I8 => {
            output_stream_for::<i8>(device, config, handler, restart, error, buffer_size)
        }
        cpal::SampleFormat::U16 => {
            output_stream_for::<u16>(device, config, handler, restart, error, buffer_size)
        }
        cpal::SampleFormat::U32 => {
            output_stream_for::<u32>(device, config, handler, restart, error, buffer_size)
        }
        cpal::SampleFormat::U8 => {
            output_stream_for::<u8>(device, config, handler, restart, error, buffer_size)
        }
        other => Err(format!("不支持的输出样本格式：{other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::soft_limit;

    #[test]
    fn soft_limit_is_transparent_below_knee_and_bounded_above() {
        // |x| <= 0.92：严格原样返回（零染色）。
        for sample in [0.0_f32, 0.25, -0.25, 0.5, -0.5, 0.92, -0.92] {
            assert_eq!(
                soft_limit(sample),
                sample,
                "膝部以下必须严格透明：{sample}"
            );
        }
        // |x| > 0.92：平滑 tanh 膝部，严格落在 (-1.0, 1.0) 内。
        for sample in [2.0_f32, -2.0, 1.0, -1.0, 8.0, -8.0] {
            let out = soft_limit(sample);
            assert!(
                out > -1.0 && out < 1.0,
                "soft_limit({sample}) = {out} 必须严格在 (-1.0, 1.0) 内"
            );
            assert_eq!(
                out.signum(),
                sample.signum(),
                "soft_limit 不得翻转极性：{sample}"
            );
        }
        // 单调光滑：采样点逐个递增，输出不得回落。
        let mut previous = soft_limit(-2.0);
        for step in 1..=400 {
            let x = -2.0 + step as f32 * 0.01;
            let out = soft_limit(x);
            assert!(
                out >= previous,
                "soft_limit 必须单调不降：x={x} prev={previous} out={out}"
            );
            previous = out;
        }
        // 膝部边界连续：略高于 0.92 的位置不得跳变。
        let just_above = soft_limit(0.9201);
        assert!(
            (just_above - 0.92).abs() < 1e-3,
            "膝部边界必须连续：soft_limit(0.9201) = {just_above}"
        );
    }
}
