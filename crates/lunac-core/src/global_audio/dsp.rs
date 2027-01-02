//! 实时热路径：tuning / 空间音效 DSP 状态、无锁环形缓冲与整帧推入。
//!
//! 切片 C5：由 `global_audio.rs` 原样拆出，逻辑与常量一字未改。

use super::*;

/// 空间音效配置（`spatial.json`）路径：优先 `config/tuning/spatial.json`，回退旧扁平 `config/spatial.json`。
pub(super) fn spatial_config_path(root: &Path) -> PathBuf {
    crate::paths::config_read_path(root, "tuning", "spatial.json")
}

/// 宽松读 `spatial.json`（camelCase / snake_case 都认，缺字段走缺省）。
/// 文件不存在 / 不是合法 JSON 一律返回 `None`（不启用空间音效）。
pub(super) fn load_spatial_config(root: &Path) -> Option<SpatialConfig> {
    let path = spatial_config_path(root);
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let get = |keys: &[&str]| keys.iter().find_map(|key| value.get(*key));
    let enabled = get(&["enabled"])
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if !enabled {
        return Some(SpatialConfig::default());
    }
    let mode = get(&["mode"])
        .and_then(serde_json::Value::as_str)
        .and_then(SpatialMode::parse)
        .unwrap_or_default();
    let preset_id = get(&["presetId", "preset_id"])
        .and_then(serde_json::Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "studio_near".to_string());
    let hrir_path = get(&["hrirPath", "hrir_path"])
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let path = Path::new(s);
            if path.is_absolute() {
                s.to_string()
            } else {
                root.join(path).to_string_lossy().into_owned()
            }
        });
    let wet_dry = get(&["wetDry", "wet_dry"])
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.85)
        .clamp(0.0, 1.0);
    Some(SpatialConfig {
        enabled: true,
        mode,
        preset_id,
        hrir_path,
        wet_dry,
    })
}

/// 采集回调的 DSP 状态（版本号热换链，与播放源同一套纪律）。
pub(super) struct DspState {
    pub(super) root: PathBuf,
    pub(super) shared: Arc<TuningShared>,
    pub(super) seen: u64,
    /// 总 DSP 开关状态：关闭时连带旁路空间音效，保证「关 DSP = 纯净直通」。
    pub(super) dsp_enabled: bool,
    /// 8ch/6ch 采集中环绕声道（FC/LFE/BL/BR/SL/SR）活跃保持帧数：
    /// 0 表示当前是纯 2ch 立体声内容（直通 FL/FR，不白白扣 -3dB 下混余量）。
    pub(super) surround_energy_hold: usize,
    pub(super) rt: Option<ChainRuntime>,
    pub(super) conv: Option<Vec<Convolver>>,
    /// 空间音效双耳虚拟器（`spatial.json` 开启时才有值）。
    pub(super) spatial: Option<SpatialVirtualizer>,
    /// 上一次读到 `spatial.json` 的修改时间（无文件 / 读不到为 `None`）。
    pub(super) spatial_mtime: Option<SystemTime>,
    /// 上一次轮询 `spatial.json` 的时间。
    pub(super) spatial_checked_at: Option<Instant>,
    /// 是否已经把 `spatial.json` 真正同步过一次（`mtime == None` 时也能区分
    /// 「还没同步过」与「同步过了，文件确实不存在」）。
    pub(super) spatial_initialized: bool,
    pub(super) channels: usize,
    pub(super) in_rate: u32,
    pub(super) out_channels: usize,
    pub(super) frame: Vec<f64>,
    pub(super) mapped: Vec<f32>,
    /// 上一帧最终输出（热切换交叉淡化的锚点），长度 = `out_channels`，零分配复用。
    pub(super) last_out: Vec<f32>,
    /// 抗爆音交叉淡化剩余帧数 / 总帧数（0 表示稳态，热路径直接拷贝）。
    pub(super) declick_remaining: usize,
    pub(super) declick_total: usize,
    /// 每个采集回调复用同一块批次缓冲。
    ///
    /// 原来每次 `on_data` 都 `Vec::with_capacity(data.len())` —— 48kHz / 256 帧下
    /// 每秒约 190 次堆分配，且发生在实时采集线程上（一次 malloc 撞上全局锁就是
    /// 一次 xrun）。复用之后热路径零分配。
    pub(super) batch: Vec<f32>,
    pub(super) meter_frames: u32,
    pub(super) fifo: Fifo,
    /// 环形缓冲允许的最大样本数（= max_frames × out_channels，整帧对齐）。
    pub(super) max_samples: usize,
}

impl DspState {
    pub(super) fn new(
        root: PathBuf,
        shared: Arc<TuningShared>,
        channels: usize,
        in_rate: u32,
        out_channels: usize,
        fifo: Fifo,
        max_frames: usize,
    ) -> Self {
        let out_channels = out_channels.max(1);
        let max_samples = max_frames.max(1) * out_channels;
        Self {
            root,
            shared,
            seen: 0,
            dsp_enabled: false,
            surround_energy_hold: 0,
            rt: None,
            conv: None,
            spatial: None,
            spatial_mtime: None,
            spatial_checked_at: None,
            spatial_initialized: false,
            channels,
            in_rate,
            out_channels,
            frame: Vec::with_capacity(channels),
            mapped: vec![0.0; out_channels],
            last_out: vec![0.0; out_channels],
            declick_remaining: 0,
            declick_total: 0,
            batch: Vec::new(),
            meter_frames: 0,
            fifo,
            max_samples,
        }
    }

    /// 触发一次约 `DECLICK_MS` 毫秒的半余弦交叉淡化：
    /// 换链 / 换空间音效后的第一帧不再从「上一帧输出」硬跳到新值（阶跃 = 爆音）。
    pub(super) fn trigger_declick(&mut self) {
        let frames = (self.in_rate as usize * DECLICK_MS / 1000).clamp(64, 4096);
        self.declick_total = frames;
        self.declick_remaining = frames;
    }

    /// 版本号没变就是一次宽松原子读；变了才拿锁、读盘、重建链。
    /// 空间音效配置（`spatial.json`）另按 `SPATIAL_POLL_INTERVAL` 轮询 mtime，
    /// 前端开关无需重启就能立即真实生效。
    pub(super) fn retune(&mut self) {
        let version = self.shared.version.load(Ordering::Relaxed);
        let chain_changed = version != self.seen;
        if chain_changed {
            self.seen = version;
            self.rebuild_chain();
        }
        self.refresh_spatial(chain_changed);
    }

    pub(super) fn rebuild_chain(&mut self) {
        self.rebuild_chain_inner();
        // 链换了（开关 DSP / 切预设 / 切 DAC 直通）：用一次短交叉淡化抹平阶跃。
        self.trigger_declick();
    }

    fn rebuild_chain_inner(&mut self) {
        self.rt = None;
        self.conv = None;
        let cfg = self.shared.snapshot();
        self.dsp_enabled = cfg.enabled;
        self.shared
            .note_stream(self.in_rate, self.channels as u32);
        if !cfg.enabled {
            return;
        }
        let cfg = tuning::for_channels(&cfg, self.channels);
        let chain = match tuning::build_chain(&self.root, &cfg, self.in_rate as f64) {
            Ok(chain) => chain,
            Err(e) => {
                eprintln!("[lunac-global] 调音链没建起来，全局回环按直通跑（{e}）");
                return;
            }
        };
        match ChainRuntime::new(&chain, self.channels) {
            Ok(runtime) => self.rt = Some(runtime),
            Err(e) => {
                eprintln!("[lunac-global] 调音链运行期建不起来，全局回环按直通跑（{e}）");
                return;
            }
        }
        if let Some(ir) = chain.ir() {
            match Convolver::new(ir) {
                Ok(convolver) => {
                    self.conv = Some((0..self.channels).map(|_| convolver.clone()).collect())
                }
                Err(e) => eprintln!("[lunac-global] 卷积内核没建起来，这一段按不卷积跑（{e}）"),
            }
        }
    }

    /// 按轮询间隔重读 `spatial.json`；mtime 没变就不重建双耳虚拟器。
    ///
    /// `force` 只用来跳过 `SPATIAL_POLL_INTERVAL` 节流（立刻 stat 一次 mtime），
    /// **不**用来跳过 mtime 比较：`mtime` 没变且已经同步过就绝不重建
    /// `SpatialVirtualizer`（8 个 1024-tap HRIR 卷积器的销毁 + 重分配 + 合成
    /// 发生在实时采集回调里，一次卡顿就是一次欠载电流声）。
    pub(super) fn refresh_spatial(&mut self, force: bool) {
        if !force
            && self
                .spatial_checked_at
                .is_some_and(|at| at.elapsed() < SPATIAL_POLL_INTERVAL)
        {
            return;
        }
        self.spatial_checked_at = Some(Instant::now());
        let path = spatial_config_path(&self.root);
        let mtime = std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok();
        if self.spatial_initialized && mtime == self.spatial_mtime {
            return;
        }
        self.spatial_mtime = mtime;
        self.spatial_initialized = true;
        let had_spatial = self.spatial.is_some();
        self.spatial = None;
        let config = load_spatial_config(&self.root);
        let rebuilt = match config {
            Some(config) if config.enabled => {
                match SpatialVirtualizer::new(&config, self.in_rate as f64) {
                    Ok(virtualizer) => {
                        self.spatial = Some(virtualizer);
                        true
                    }
                    Err(e) => {
                        eprintln!("[lunac-global] 空间音效没建起来，本次按直通跑（{e}）");
                        false
                    }
                }
            }
            _ => false,
        };
        if rebuilt || had_spatial {
            self.trigger_declick();
        }
    }

    /// 把当前积累的一帧做完 DSP 并追加到 `batch`。
    ///
    /// **不拿锁**：调用方（`InputHandler::on_data`）会把整个回调的帧都攒进同一个
    /// batch，最后只写一次无锁环形缓冲。`retune()` 也由调用方在每个回调开头做一次。
    pub(super) fn flush_frame_into(&mut self, batch: &mut Vec<f32>) {
        if self.frame.len() != self.channels {
            self.frame.clear();
            return;
        }
        if let Some(runtime) = self.rt.as_mut() {
            let _ = runtime.process_frame(&mut self.frame);
            // 与播放源同一份共享快照：面板的实时电平表在全局模式下同样有数。
            self.meter_frames += 1;
            if self.meter_frames >= tuning::METER_FRAME_INTERVAL {
                self.meter_frames = 0;
                tuning::publish_meter(&self.root, runtime.meter_snapshot());
            }
        }
        if let Some(convolvers) = self.conv.as_mut() {
            for (channel, value) in self.frame.iter_mut().enumerate() {
                if let Some(convolver) = convolvers.get_mut(channel) {
                    *value = convolver.process_sample(*value);
                }
            }
        }
        // 空间音效：仅当总 DSP 开关打开且空间音效开启时才跑双耳虚拟化；
        // 关闭总 DSP 开关时彻底旁路空间音效，杜绝「关 DSP 仍有空间染色与 CPU 拖垮」。
        let spatial_active = self.dsp_enabled && self.spatial.is_some();
        if spatial_active {
            if let Some(spatial) = self.spatial.as_mut() {
                let channels = self.channels.max(1);
                if channels >= 8 {
                    let mut ch8 = [0.0f64; 8];
                    ch8.copy_from_slice(&self.frame[..8]);
                    let (left, right) = spatial.process_71(&ch8);
                    self.frame[0] = left;
                    self.frame[1] = right;
                } else if channels >= 2 {
                    let (left, right) = spatial.process_stereo(self.frame[0], self.frame[1]);
                    self.frame[0] = left;
                    self.frame[1] = right;
                } else {
                    let (left, right) = spatial.process_stereo(self.frame[0], self.frame[0]);
                    self.frame[0] = 0.5 * (left + right);
                }
            }
        }
        let in_channels = self.channels.max(1);
        self.mapped.clear();
        if !spatial_active && in_channels >= 6 && self.out_channels == 2 {
            // 智能多声道感知：检测 FC/LFE/BL/BR/SL/SR 是否真的携带能量。
            // · 真实 5.1/7.1 环绕源 ⇒ ITU-R BS.775 恒功率下混（保持 1 秒平滑窗口）；
            // · 纯 2ch 立体声经 8ch CABLE In 16ch 路过 ⇒ 直接 1.0 原幅输出 FL/FR，
            //   不再强乘 0.7071（-3 dB）导致听感发闷萎缩。
            let surround_end = in_channels.min(8);
            let has_surround = self.frame[2..surround_end]
                .iter()
                .any(|&sample| sample.abs() > 1e-5);
            if has_surround {
                self.surround_energy_hold = self.in_rate.max(1) as usize;
            } else if self.surround_energy_hold > 0 {
                self.surround_energy_hold -= 1;
            }
            if self.surround_energy_hold > 0 {
                let (left, right) = downmix_surround_to_stereo(&self.frame);
                self.mapped.push(left);
                self.mapped.push(right);
            } else {
                self.mapped.push(self.frame[0] as f32);
                self.mapped.push(self.frame[1] as f32);
            }
        } else {
            for channel in 0..self.out_channels {
                let value = if self.out_channels == 1 {
                    self.frame.iter().sum::<f64>() / in_channels as f64
                } else {
                    self.frame[channel % in_channels]
                };
                self.mapped.push(value as f32);
            }
        }
        if self.declick_remaining > 0 {
            // 换链瞬间：半余弦交叉淡化「上一帧输出 → 新链输出」，消除阶跃爆音。
            let total = self.declick_total.max(1);
            let progress = (total - self.declick_remaining) as f32 / total as f32;
            let w = 0.5 - 0.5 * (std::f32::consts::PI * progress).cos();
            for (channel, value) in self.mapped.iter_mut().enumerate() {
                let previous = self.last_out.get(channel).copied().unwrap_or(0.0);
                *value = previous * (1.0 - w) + *value * w;
                if let Some(last) = self.last_out.get_mut(channel) {
                    // 温热衰减：避免旧链残留的直流分量拖尾。
                    *last = previous * DECLICK_DECAY;
                }
            }
            self.declick_remaining -= 1;
        } else if self.last_out.len() == self.mapped.len() {
            // 稳态：零分配拷贝，供下一次切链当锚点。
            self.last_out.copy_from_slice(&self.mapped);
        }
        batch.extend_from_slice(&self.mapped);
        self.frame.clear();
    }
}

/// 热切换交叉淡化的时长（毫秒）。
const DECLICK_MS: usize = 18;
/// 交叉淡化期间锚点每帧的温和衰减系数。
const DECLICK_DECAY: f32 = 0.995;

// ── ITU-R BS.775 标准 7.1 / 5.1 → 2.0 恒功率下混 ─────────────────────
//
// 7.1 布局：FL=0 FR=1 FC=2 LFE=3 BL=4 BR=5 SL=6 SR=7
// 5.1 布局：FL=0 FR=1 FC=2 LFE=3 BL=4 BR=5
// 中置 / 环绕统一按 -3dB（0.7071）恒功率混入，LFE 按 0.5 并入；
// 输出整体再乘 -3dB 余量，单帧峰值超 1.0 时等比例温和压缩（保声像、不削波）。
const DOWNMIX_CENTER: f64 = 0.7071;
const DOWNMIX_LFE: f64 = 0.5;
const DOWNMIX_SURROUND: f64 = 0.7071;
const DOWNMIX_HEADROOM: f64 = 0.7071;

/// 把 6ch（5.1）或 8ch（7.1）整帧按 ITU-R BS.775 恒功率下混成立体声。
pub(super) fn downmix_surround_to_stereo(frame: &[f64]) -> (f32, f32) {
    let mut left = frame[0];
    let mut right = frame[1];
    if frame.len() >= 6 {
        let fc = frame[2];
        let lfe = frame[3];
        let bl = frame[4];
        let br = frame[5];
        left += DOWNMIX_CENTER * fc + DOWNMIX_LFE * lfe + DOWNMIX_SURROUND * bl;
        right += DOWNMIX_CENTER * fc + DOWNMIX_LFE * lfe + DOWNMIX_SURROUND * br;
    }
    if frame.len() >= 8 {
        left += DOWNMIX_SURROUND * frame[6];
        right += DOWNMIX_SURROUND * frame[7];
    }
    left *= DOWNMIX_HEADROOM;
    right *= DOWNMIX_HEADROOM;
    // 温和防过载：仅在单帧峰值超过满刻度时等比例压缩，保持左右声像关系。
    let peak = left.abs().max(right.abs());
    if peak > 1.0 {
        left /= peak;
        right /= peak;
    }
    (left as f32, right as f32)
}

// ── 无锁 SPSC 环形缓冲（采集回调只写、播放回调只读）──────────────────
//
// 之前是 `Arc<Mutex<VecDeque<f32>>>`：采集回调与播放回调各自一秒几十上百次
// 抢同一把锁，撞上就是一次 xrun（听感上的爆音）。这里是极简的定长 2 的幂次
// 无锁 SPSC 环：构造时一次分配（`RING_CAPACITY` 个 f32），热路径零堆分配；
// 读写游标是 `AtomicUsize`，用 Acquire/Release 配对保证 slot 可见性。
//
// 单生产者（采集回调）只推进 `head`；单消费者（播放回调）正常只推进 `tail`；
// 溢出时生产者会通过 CAS 丢弃最旧的整帧样本（这也是唯一让生产者碰 `tail` 的地方，
// 消费者用 CAS 循环兼容这种偶发抢占）。
pub(super) struct RingBuffer {
    pub(super) slots: Box<[UnsafeCell<f32>]>,
    pub(super) mask: usize,
    pub(super) head: AtomicUsize,
    pub(super) tail: AtomicUsize,
}

// 安全性：SPSC + Acquire/Release 游标协议保证生产者与消费者不会同时访问同一个 slot。
unsafe impl Sync for RingBuffer {}
unsafe impl Send for RingBuffer {}

impl RingBuffer {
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

    /// 生产者写入单个样本；已满返回 false（绝不覆盖消费者还没读的数据）。
    #[cfg(test)]
    pub(super) fn push(&self, value: f32) -> bool {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head.wrapping_sub(tail) >= self.capacity() {
            return false;
        }
        // 生产者独占 [head, head+1) 这个 slot：消费者只有 tail < head 才有权读。
        unsafe {
            *self.slots[head & self.mask].get() = value;
        }
        self.head.store(head.wrapping_add(1), Ordering::Release);
        true
    }

    /// 生产者写入一批样本（按空闲空间截断），返回实际写入个数。零分配、零锁。
    pub(super) fn push_slice(&self, data: &[f32]) -> usize {
        let capacity = self.capacity();
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        let free = capacity.saturating_sub(head.wrapping_sub(tail).min(capacity));
        let n = data.len().min(free);
        for (i, value) in data[..n].iter().enumerate() {
            unsafe {
                *self.slots[head.wrapping_add(i) & self.mask].get() = *value;
            }
        }
        if n > 0 {
            self.head
                .store(head.wrapping_add(n), Ordering::Release);
        }
        n
    }

    /// 生产者丢弃最旧的 `n` 个样本（溢出时用；调用方保证是整帧的倍数）。
    pub(super) fn drop_oldest(&self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let head = self.head.load(Ordering::Acquire);
        let mut tail = self.tail.load(Ordering::Acquire);
        let mut dropped = 0;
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

    /// 消费者取出队首样本。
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

    /// 窥视队首第 `offset` 个样本（不消费；重采样插值要用）。
    pub(super) fn peek(&self, offset: usize) -> Option<f32> {
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Acquire);
        if head.wrapping_sub(tail) <= offset {
            return None;
        }
        Some(unsafe { *self.slots[tail.wrapping_add(offset) & self.mask].get() })
    }
}

/// 采集侧交错 f32 样本队列（输出回调按自己的速率取）。无锁 SPSC。
pub(super) type Fifo = Arc<RingBuffer>;

/// 向环形缓冲推入一批**完整帧**；溢出时按整帧丢弃最旧的数据。
///
/// 关键纪律：丢弃单位永远是 `channels` 个样本（一帧），绝不单个弹出。单个弹出会让
/// 后续所有样本的左右声道整体错位 —— 听起来像左右互换 + 持续撕裂。
pub(super) fn push_frames_frame_aligned(fifo: &RingBuffer, batch: &[f32], max_samples: usize, channels: usize) {
    if channels == 0 || batch.is_empty() || channels > fifo.capacity() {
        return;
    }
    let max_samples = max_samples.min(fifo.capacity());
    let max_samples = (max_samples / channels).max(1) * channels;
    let complete = batch.len() / channels * channels;
    let batch = &batch[..complete];
    if batch.is_empty() {
        return;
    }
    let overflow = (fifo.len() + batch.len()).saturating_sub(max_samples);
    if overflow > 0 {
        // 向上取整到整帧；同时不超过 fifo 里已有的整帧总数。
        let drop_samples = (overflow.div_ceil(channels) * channels).min(fifo.len());
        let drop_samples = drop_samples / channels * channels;
        if drop_samples > 0 {
            fifo.drop_oldest(drop_samples);
        }
    }
    // 一批就比整个容量还大：只保留这批里最新的 room 个样本，仍按整帧截取。
    let room = max_samples.saturating_sub(fifo.len()) / channels * channels;
    if room == 0 {
        return;
    }
    if batch.len() <= room {
        fifo.push_slice(batch);
    } else {
        fifo.push_slice(&batch[batch.len() - room..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f32 = 1e-4;

    fn frame71(values: &[(usize, f64)]) -> [f64; 8] {
        let mut frame = [0.0f64; 8];
        for (index, value) in values {
            frame[*index] = *value;
        }
        frame
    }

    #[test]
    fn bs775_downmix_71_keeps_center_lfe_and_surround() {
        // 前置左右：各按 0.7071 余量输出，互不串扰。
        let (left, right) = downmix_surround_to_stereo(&frame71(&[(0, 1.0)]));
        assert!((left - 0.7071).abs() < EPS, "left={left}");
        assert!(right.abs() < EPS, "right={right}");

        // 中置人声：恒功率 0.7071 同时进左右，再乘 0.7071 余量。
        let (left, right) = downmix_surround_to_stereo(&frame71(&[(2, 1.0)]));
        let expected = (0.7071 * 0.7071) as f32;
        assert!((left - expected).abs() < EPS, "left={left}");
        assert!((right - expected).abs() < EPS, "right={right}");

        // 低音通道：0.5 并入左右。
        let (left, right) = downmix_surround_to_stereo(&frame71(&[(3, 1.0)]));
        let expected = (0.5 * 0.7071) as f32;
        assert!((left - expected).abs() < EPS, "left={left}");
        assert!((right - expected).abs() < EPS, "right={right}");

        // 后置左右 BL/BR（按 0.7071 下混再乘 0.7071 余量）。
        let expected_sur = (0.7071 * 0.7071) as f32;
        let (left, right) = downmix_surround_to_stereo(&frame71(&[(4, 1.0)]));
        assert!((left - expected_sur).abs() < EPS, "left={left}");
        assert!(right.abs() < EPS, "right={right}");
        let (left, right) = downmix_surround_to_stereo(&frame71(&[(5, 1.0)]));
        assert!(left.abs() < EPS, "left={left}");
        assert!((right - expected_sur).abs() < EPS, "right={right}");

        // 侧置左右 SL/SR：8ch 独有（同样按 0.7071 下混再乘 0.7071 余量）。
        let (left, right) = downmix_surround_to_stereo(&frame71(&[(6, 1.0)]));
        assert!((left - expected_sur).abs() < EPS, "left={left}");
        assert!(right.abs() < EPS, "right={right}");
        let (left, right) = downmix_surround_to_stereo(&frame71(&[(7, 1.0)]));
        assert!(left.abs() < EPS, "left={left}");
        assert!((right - expected_sur).abs() < EPS, "right={right}");
    }

    #[test]
    fn bs775_downmix_51_matches_formula() {
        let mut frame = [0.0f64; 6];
        frame[0] = 0.125;
        frame[1] = 0.25;
        frame[2] = 0.375;
        frame[3] = 0.125;
        frame[4] = 0.25;
        frame[5] = 0.5;
        let (left, right) = downmix_surround_to_stereo(&frame);
        let expected_left = ((0.125 + 0.7071 * 0.375 + 0.5 * 0.125 + 0.7071 * 0.25) * 0.7071) as f32;
        let expected_right = ((0.25 + 0.7071 * 0.375 + 0.5 * 0.125 + 0.7071 * 0.5) * 0.7071) as f32;
        assert!((left - expected_left).abs() < EPS, "left={left}");
        assert!((right - expected_right).abs() < EPS, "right={right}");
    }

    #[test]
    fn bs775_downmix_soft_limits_overload_without_losing_image() {
        let hot = frame71(&[(0, 1.0), (1, 1.0), (2, 1.0), (3, 1.0), (4, 1.0), (5, 1.0), (6, 1.0), (7, 1.0)]);
        let (left, right) = downmix_surround_to_stereo(&hot);
        assert!(left.is_finite() && right.is_finite());
        assert!(left.abs() <= 1.0 + EPS, "left={left}");
        assert!(right.abs() <= 1.0 + EPS, "right={right}");
        assert!((left - right).abs() < EPS, "对称输入应保持左右对称");

        // 只有单侧超载时也要保持声像比例（right = 0.5 * left 的输入仍按比例缩）。
        let skewed = frame71(&[(0, 4.0), (1, 2.0)]);
        let (left, right) = downmix_surround_to_stereo(&skewed);
        assert!(left.abs() <= 1.0 + EPS, "left={left}");
        assert!((right - left * 0.5).abs() < EPS, "left={left} right={right}");
    }

    /// 换链瞬间不能出现阶跃：上一帧输出 0.8、新链输出 0.0 时，
    /// 首帧跳变必须被半余弦交叉淡化抹平（< 0.05），并在 `declick_total` 帧内收敛到新值。
    #[test]
    fn declick_ramp_eliminates_step_discontinuity_on_chain_switch() {
        let root = std::env::temp_dir().join(format!(
            "lunac-global-audio-declick-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let fifo: Fifo = Arc::new(RingBuffer::with_capacity(RING_CAPACITY));
        let shared = tuning::shared_handle(&root);
        let mut state = DspState::new(root.clone(), shared, 2, 48_000, 2, fifo, 16);

        // 上一帧稳定输出 0.8。
        state.last_out.copy_from_slice(&[0.8, 0.8]);
        state.trigger_declick();
        let total = state.declick_total;
        assert!((64..=4096).contains(&total), "total={total}");
        assert_eq!(state.declick_remaining, total);

        let mut batch: Vec<f32> = Vec::new();
        let mut previous = 0.8f32;
        let mut first_step = f32::MAX;
        for index in 0..total {
            batch.clear();
            state.frame.clear();
            // 新链输出 0.0（例如刚打开 DSP / 切了预设）。
            state.frame.extend_from_slice(&[0.0, 0.0]);
            state.flush_frame_into(&mut batch);
            assert_eq!(batch.len(), 2, "index={index}");
            let out = batch[0];
            let step = (out - previous).abs();
            if index == 0 {
                first_step = step;
            }
            assert!(step < 0.05, "第 {index} 帧跳变过大：{previous} -> {out}");
            assert!(out.is_finite(), "index={index} out={out}");
            previous = out;
        }
        assert!(
            first_step < 0.05,
            "首帧仍存在阶跃爆音：first_step={first_step}"
        );
        assert_eq!(state.declick_remaining, 0, "淡化应在 declick_total 帧内结束");
        assert!(
            previous.abs() < 0.01,
            "淡化结束后应收敛到新链输出 0.0：{previous}"
        );

        // 稳态：淡化结束后直接输出新链结果，并刷新锚点（热路径零分配）。
        batch.clear();
        state.frame.extend_from_slice(&[0.25, 0.25]);
        state.flush_frame_into(&mut batch);
        assert!((batch[0] - 0.25).abs() < EPS, "out={}", batch[0]);
        assert!((state.last_out[0] - 0.25).abs() < EPS, "last_out={}", state.last_out[0]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
