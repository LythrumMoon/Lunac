// ── 效果链与渲染（WAV → DSP → WAV 的中间那一段）────────────────────
//
// 一条链 = **一段 preamp + N 段双二阶**，顺序即处理顺序。就这些 —— 不再长出别的概念。
//
// **preamp 放在最前**，它是整条链的**余量控制**（`x * 10^(preamp_db/20)`）：
// 把它并进第一段的系数也行，但那样「链的总增益」就不再是「preamp + 各段之和」，
// 上面板也好、给 AI 看也好都会绕。放在最前面，`response_db()` 就是一行加法。
//
// **削波在这里不被处理，只被暴露**：DSP 内环全是 f64，`+12dB` 的链喂满量程信号
// 出来就是 2.0 —— 这是**正确**的（浮点域没有削波这回事）。越界只在写整数 WAV 时
// 被钳位，而 `wav::Audio::clipped_samples()` 会把它数出来。所以「防削波」的正确
// 形态是：**渲染完先看峰值与越界样本数，再决定 preamp 减多少** —— 而不是在链里
// 偷偷夹一个 limiter（那会把用户要的增益也一起夹掉，还查不出来）。

use crate::biquad::{Biquad, State};
use crate::config::{
    ChainConfig, CrossfeedMode, Filter, MAX_DAMPING_DB, MAX_LIMITER_RATIO, MAX_PREAMP_DB,
    MAX_STEREO_DELAY_US, MAX_STEREO_WIDTH, MAX_SUB_BASS_CUTOFF_HZ, MIN_LIMITER_CEILING_DB,
    MIN_LIMITER_RATIO, MIN_LIMITER_THRESHOLD_DB,
};
use crate::measure::{self, Response};
use crate::wav::Audio;

/// 限幅器的目标上限（约 −0.3 dBFS）。挑 0.966 而不是 1.0：整数写回那一层会在
/// `±1.0` 上做钳位，贴到 1.0 的样本再经过一次量化就可能越界。
const LIMITER_CEILING: f64 = 0.966;

/// 实时参数平滑的时间常数（秒）。5ms ⇒ 63% 的路程；到 99% 约 23ms，
/// 而对 1kHz 这个「可听的最敏感段」来说 5ms 只有 5 个周期 —— 足以把台阶抹成斜坡。
///
/// **为什么必须有它**：宿主线程把新参数写进 runtime 的那一刻，如果逐样本直接换值，
/// 输出就会出现一个台阶（click），连续拖动则是一串台阶（zipper noise）。
const SMOOTHING_TAU_SECS: f64 = 0.005;

/// 平滑器「落到位」的判据（相对误差）。一阶指数永远到不了目标（只是越来越近），
/// 所以在 1e-10 就把它钉到目标上：既避免无限长的尾巴，也让「中性参数 ⇒ 逐位直通」
/// 这条在平滑结束后仍然成立。
const SMOOTH_SNAP: f64 = 1e-10;

/// 一次读表拿到的**电平快照**（`ChainRuntime::meter_snapshot`）。
///
/// 全部是「上一帧为止」的状态：峰值 / RMS 都是指数包络（有释放时间），所以它们
/// **不等于**「这段音频的绝对最大值」——要那个数请用 `wav::Audio::peak()`。
/// 线性幅度与 dB 两种口径都给出，免得调用方各自再算一遍 `log10`（口径分家过一次）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MeterSnapshot {
    pub peak_l: f64,
    pub peak_r: f64,
    pub rms_l: f64,
    pub rms_r: f64,
    pub peak_db_l: f64,
    pub peak_db_r: f64,
    pub rms_db_l: f64,
    pub rms_db_r: f64,
    /// 本次 `reset_meter` 以来，**送出链之后**仍然 |s| > 1.0 的样本数。
    pub clipped_samples: u64,
    /// 自动预增益限幅器当前的衰减量（dB，>= 0）。`auto_preamp` 关时恒为 0。
    pub auto_preamp_reduction_db: f64,
}

/// 一条可运行的链（**只有系数，没有状态** —— 状态全在 `ChainRuntime` 里）。
#[derive(Debug, Clone)]
pub struct Chain {
    preamp: f64,
    preamp_db: f64,
    /// 编译这条链时的采样率。运行期平滑的速率（`Smoother` 的系数）由它定 ——
    /// 同一条配置在 44.1k / 48k 上各自 `build`，各自拿自己的速率。
    sample_rate: f64,
    stages: Vec<Biquad>,
    /// 全局延迟的样本数（0 = 不延迟）。按**音频自己的采样率**换算。
    delay_samples: usize,
    /// 声道复制对（`from → to`）。
    copies: Vec<(usize, usize)>,
    /// 卷积用的脉冲响应（`None` = 这条链不做卷积）。在 `build` 时就从磁盘读好并校验
    ///（单声道 + 采样率一致），运行期不再碰文件。
    ir: Option<Vec<f64>>,
    /// 条件段（If / Else，按声道）。系数在这里备好，**每条声道跑哪一串**要到
    /// `ChainRuntime::new` 拿到声道数才能定（见 `CondStage`）。
    cond: Vec<CondStage>,
    /// ①②′③④ 之外的相位 2 参数 —— 全部在 `build` 里**预换算**成运行期直接能乘 /
    /// 直接比的形式（`db_to_linear`、`f64::exp` 这类都不该进逐样本内环）。
    p2: Phase2Params,
}

/// Phase 2（Batch 1B）参数：预换算、预校验完了之后的形态。
///
/// **全部处于「中性」时整批阶段必须被跳过** —— 老配置不带这些字段、落到的就是中性值，
/// 于是老素材仍逐位直通（`an_empty_chain_is_a_bit_exact_passthrough` 钉着这条）。
#[derive(Debug, Clone, Copy)]
struct Phase2Params {
    /// 左右增益（平衡 × 本声道 damping 已乘好）。中性 = (1.0, 1.0)。
    left_gain: f64,
    right_gain: f64,
    /// 单边延迟（**小数样本**，整数部分与插值权重分开）。全 0 = 不延迟。
    left_delay_samples: f64,
    right_delay_samples: f64,
    crossfeed_mode: CrossfeedMode,
    /// 交叉馈送的混合系数 `k`（已含强度）。0 = 不馈送。
    crossfeed_k: f64,
    /// 交叉馈送的低通系数 `alpha`（`1 - exp(-2πfc/fs)`）。
    crossfeed_alpha: f64,
    /// 交叉馈送的延迟样本数（整数部分）与线性插值权重。
    crossfeed_delay_int: usize,
    crossfeed_delay_frac: f64,
    /// 立体声宽度。1.0 = 中性。
    stereo_width: f64,
    auto_preamp: bool,
    /// 限幅器的释放系数（~300ms 时间常数）。
    limiter_release: f64,
    /// 峰值包络的释放系数（~300ms）与 RMS 的滑动系数（~100ms）。
    peak_decay: f64,
    rms_alpha: f64,
    // ── 新增 4 枚效果器（缺省全部中性，完全被跳过）──
    /// 限幅与动态压缩。
    limiter: bool,
    /// 绝对峰值天花板（线性）。
    limiter_ceiling: f64,
    /// 压缩阈值（线性）。
    limiter_threshold: f64,
    /// 压缩比（>= 1）。
    limiter_ratio: f64,
    /// 限幅器包络释放系数（~120ms）。
    limiter_cream_release: f64,
    /// 等响度补偿。
    loudness: bool,
    loudness_amount: f64,
    /// 等响度补偿的一阶低 / 高架权重（预换算成 `1 - exp(-2πfc/fs)`）。
    loudness_low_alpha: f64,
    loudness_high_alpha: f64,
    /// 电子管温润染色。
    tube_warmth: bool,
    tube_drive: f64,
    /// 超低频激励。
    sub_bass: bool,
    sub_bass_amount: f64,
    /// 超低频激励的基频提取 / 谐波高通权重（预换算）。
    sub_bass_low_alpha: f64,
    sub_bass_high_alpha: f64,
}

impl Phase2Params {
    /// 中性参数（全关）。`Chain::build` 用它兜住「配置是老形态」的那些字段，
    /// 单测也用它验证「中性 ⇒ 逐位直通」。
    #[cfg(test)]
    fn neutral(sample_rate: f64) -> Phase2Params {
        Phase2Params {
            left_gain: 1.0,
            right_gain: 1.0,
            left_delay_samples: 0.0,
            right_delay_samples: 0.0,
            crossfeed_mode: CrossfeedMode::Off,
            crossfeed_k: 0.0,
            crossfeed_alpha: 0.0,
            crossfeed_delay_int: 0,
            crossfeed_delay_frac: 0.0,
            stereo_width: 1.0,
            auto_preamp: false,
            limiter_release: release_coeff(0.3, sample_rate),
            peak_decay: peak_decay(sample_rate),
            rms_alpha: release_coeff(0.1, sample_rate),
            limiter: false,
            limiter_ceiling: 0.966,
            limiter_threshold: 1.0,
            limiter_ratio: 1.0,
            limiter_cream_release: release_coeff(0.12, sample_rate),
            loudness: false,
            loudness_amount: 0.0,
            loudness_low_alpha: 0.0,
            loudness_high_alpha: 0.0,
            tube_warmth: false,
            tube_drive: 0.0,
            sub_bass: false,
            sub_bass_amount: 0.0,
            sub_bass_low_alpha: 0.0,
            sub_bass_high_alpha: 0.0,
        }
    }
}

/// 一阶指数包络的**接近系数**（`1 - exp(-1/(τ·fs))`）：`y += a * (x - y)` 里那个 `a`，
/// 时间常数 `τ` 秒。`τ·fs` 就是「几个样本走到 63%」。
fn release_coeff(tau_secs: f64, sample_rate: f64) -> f64 {
    1.0 - (-1.0 / (tau_secs * sample_rate)).exp()
}

/// 峰值包络的**衰减乘数**（约 300ms 掉一个 e）：`peak = max(|x|, peak * peak_decay)`。
///
/// 注意它与 `release_coeff` **不是同一个数**：那个是「乘以系数往目标靠」，这个是「每个样本
/// 乘一个略小于 1 的数」。混用会让包络释放快一个数量级（`1 - e^-1` ≈ 0.632 当乘数 ⇒
/// 一两个样本就掉光），电平表会跟着抖成噪声。
fn peak_decay(sample_rate: f64) -> f64 {
    (-1.0 / (0.3 * sample_rate)).exp()
}

/// 逐样本的**一阶指数平滑器**：`y += a * (x - y)`，`a = 1 - exp(-1/(τ·fs))`。
///
/// 用在实时通路上：`set(x)` 换目标，`next()` 每个样本走一小步。两个性质是刻意的：
///   · 纯值语义（`Copy`）—— 挂在 runtime 上，逐样本调用**零分配**；
///   · 到位后 `y != x` 分支为假 —— 于是中性参数在稳定之后**逐位直通**，
///     `an_empty_chain_is_a_bit_exact_passthrough` 那种判据不会被平滑尾巴污染。
///
/// `next()` 每个样本只做一次乘加（`y - x` 那一项），没有 `exp`、没有判断分支的深层逻辑。
#[derive(Debug, Clone, Copy)]
pub struct Smoother {
    current: f64,
    target: f64,
    /// 接近系数 `1 - exp(-1/(τ·fs))`，由采样率与时间常数在 `new` 里算好。
    coeff: f64,
}

impl Smoother {
    /// 从 `value` 起、以 `tau_secs` 的时间常数向目标靠。
    pub fn new(value: f64, tau_secs: f64, sample_rate: f64) -> Smoother {
        let coeff = release_coeff(tau_secs.max(1e-9), sample_rate.max(1.0));
        Smoother {
            current: value,
            target: value,
            coeff: coeff.clamp(1e-9, 1.0),
        }
    }

    /// 线性值的平滑器（增益 / 宽度 / 启用度这类**线性域**参数）。
    pub fn linear(value: f64, sample_rate: f64) -> Smoother {
        Smoother::new(value, SMOOTHING_TAU_SECS, sample_rate)
    }

    /// dB 值的平滑器 —— **在 dB 域里插值**：增益在听感上是对数的，
    /// 线性域里两端相差 -30dB 时，前 63% 的路程只走了 0.1dB，听上去像卡住了一下。
    pub fn db(db: f64, sample_rate: f64) -> Smoother {
        Smoother::new(db, SMOOTHING_TAU_SECS, sample_rate)
    }

    /// 换目标值。**调用方负责把值夹在合法区间内**（`Chain::build` 已经校验过配置，
    /// 运行期改参数走 `ChainRuntime::set_*`，那些方法自己挡非法值）。
    #[inline]
    pub fn set(&mut self, target: f64) {
        if target.is_finite() {
            self.target = target;
        }
    }

    /// 立刻跳到目标（**只能在不发声时用**：初始化 / `reset()` / 换流）。
    #[inline]
    pub fn snap(&mut self, target: f64) {
        if target.is_finite() {
            self.target = target;
            self.current = target;
        }
    }

    /// 当前值（上一次 `next()` 之后的位置）。
    #[inline]
    pub fn current(&self) -> f64 {
        self.current
    }

    /// 目标值。
    #[inline]
    pub fn target(&self) -> f64 {
        self.target
    }

    /// 到位了没有（含「已经钉到目标上」这一态）。
    #[inline]
    pub fn is_settled(&self) -> bool {
        self.current == self.target
    }

    /// 走一个样本，返回新的当前值。
    #[inline]
    pub fn next(&mut self) -> f64 {
        if self.current != self.target {
            self.current += self.coeff * (self.target - self.current);
            let tol = SMOOTH_SNAP * self.target.abs().max(1e-12);
            if (self.target - self.current).abs() <= tol {
                self.current = self.target;
            }
        }
        self.current
    }
}

/// 一段条件滤波器组（`ChainConfig::CondBlock` 编译成系数之后的形态）。
#[derive(Debug, Clone)]
struct CondStage {
    /// 命中的声道下标（越界校验在 `ChainRuntime::new`）。
    channel: usize,
    then_stages: Vec<Biquad>,
    else_stages: Vec<Biquad>,
}

/// 把一串**已校验**的滤波器设计成双二阶，并逐段挡住不稳定系数。
///
/// `prefix` 为空 ⇒ 错误是「第 N 段…」（普通 `filters` 的老口径，测试钉着它）；
/// 非空 ⇒ 「`<prefix>` 第 N 段…」（条件段的 then / else，得能定位到是哪一块的哪一边）。
fn build_stages(filters: &[Filter], sample_rate: f64, prefix: &str) -> Result<Vec<Biquad>, String> {
    let mut out = Vec::with_capacity(filters.len());
    for (i, f) in filters.iter().enumerate() {
        let at = if prefix.is_empty() {
            format!("第 {} 段", i + 1)
        } else {
            format!("{prefix} 第 {} 段", i + 1)
        };
        // 配置那一层管「参数是否合理」，这里管「设计结果能不能用」。
        // 不稳定的系数进了渲染只会得到一段爆音，且很难回查到是哪一段。
        let b = Biquad::design(f.kind, f.freq_hz, f.gain_db, f.q, sample_rate)
            .map_err(|e| format!("{at}：{e}"))?;
        if !b.is_stable() {
            return Err(format!(
                "{at}（{}）：设计出的系数不稳定（频率太贴近 Nyquist？）",
                f.kind.name()
            ));
        }
        out.push(b);
    }
    Ok(out)
}

/// 把配置里那几项立体声 / 通道微调**预换算**成运行期直接能乘 / 直接比的形式。
///
/// 校验已经在 `Chain::build` 里做过（与 `config` 同一套 `check_range` 口径）；这里只做
/// 「配置单位 → 样本 / 系数」的换算。全部中性 ⇒ 各阶段在逐样本里各自被跳过，老配置仍逐位直通。
fn build_phase2(cfg: &ChainConfig, sample_rate: f64) -> Result<Phase2Params, String> {
    if !sample_rate.is_finite() || sample_rate <= 0.0 {
        return Err(format!("采样率非法：{sample_rate}"));
    }
    // preamp（dB）：进链之前唯一的增益旋钮。区间直接取 `config` 那个常量
    //（−60..=+60）—— 这里挡的是程序化调用绕过 config 的情形，不另立一份数字。
    if !cfg.preamp_db.is_finite() || cfg.preamp_db.abs() > MAX_PREAMP_DB {
        return Err(format!(
            "preamp_db 必须是 ±{MAX_PREAMP_DB} dB 内的有限值，收到 {}",
            cfg.preamp_db
        ));
    }
    // 平衡：往哪边偏就把**对侧**压下去（balance > 0 = 偏右 ⇒ 左声道变小），
    // 再乘本声道的衰减。两者都是线性增益，乘法交换，顺序不影响结果。
    let left_gain = (if cfg.balance > 0.0 { 1.0 - cfg.balance } else { 1.0 })
        * db_to_linear(cfg.left_damping_db);
    let right_gain = (if cfg.balance < 0.0 { 1.0 + cfg.balance } else { 1.0 })
        * db_to_linear(cfg.right_damping_db);

    let left_delay_samples = cfg.left_delay_us * 1e-6 * sample_rate;
    let right_delay_samples = cfg.right_delay_us * 1e-6 * sample_rate;

    // 交叉馈送：两种网络只差「低通截止 / 延迟 / 混合量」三个数，其余共用同一条计算。
    let (fc, delay_us, base_k) = match cfg.crossfeed_mode {
        CrossfeedMode::Off => (0.0, 0.0, 0.0),
        CrossfeedMode::ChuMoy => (700.0, 260.0, 0.35),
        CrossfeedMode::JanMeier => (650.0, 300.0, 0.45),
    };
    let crossfeed_k = base_k * cfg.crossfeed_strength;
    // 低通系数（一阶，`y += alpha * (x - y)`）：`alpha = 1 - exp(-2πfc/fs)`。
    let crossfeed_alpha = if crossfeed_k > 0.0 {
        1.0 - (-2.0 * std::f64::consts::PI * fc / sample_rate).exp()
    } else {
        0.0
    };
    // 对面声道的延迟：整数部分进环形缓冲，小数部分进线性插值权重。
    let delay_samples = delay_us * 1e-6 * sample_rate;
    let crossfeed_delay_int = delay_samples.floor() as usize;
    let crossfeed_delay_frac = delay_samples - crossfeed_delay_int as f64;
    // 归一化**不在这里存**：单声道（L == R）时的直流增益是 `1 + k`，但那一步必须按
    // **本样本的 k** 现算（`crossfeed_frame` 里那个 `norm`）—— 存一个配置期的常量，
    // 开 / 关的斜坡中途就会算出 `(1 + k_t)/(1 + k_0)`，正是要消灭的那种台阶。

    // 交叉馈送的低通系数 `alpha`：`1 - exp(-2πfc/fs)`（与 biquad 无关的一阶）
    // 限幅与动态压缩（与 config 同一套 check_range 口径，挡住绕过 config 的调用）。
    crate::config::check_range(
        "limiter.ceiling_db",
        cfg.limiter.ceiling_db,
        MIN_LIMITER_CEILING_DB,
        0.0,
    )?;
    crate::config::check_range(
        "limiter.threshold_db",
        cfg.limiter.threshold_db,
        MIN_LIMITER_THRESHOLD_DB,
        0.0,
    )?;
    crate::config::check_range(
        "limiter.ratio",
        cfg.limiter.ratio,
        MIN_LIMITER_RATIO,
        MAX_LIMITER_RATIO,
    )?;
    crate::config::check_range("loudness.amount", cfg.loudness.amount, 0.0, 1.0)?;
    crate::config::check_range("tube_warmth.drive", cfg.tube_warmth.drive, 0.0, 1.0)?;
    crate::config::check_range("sub_bass.amount", cfg.sub_bass.amount, 0.0, 1.0)?;
    let max_cutoff = MAX_SUB_BASS_CUTOFF_HZ.min(sample_rate / 2.0);
    if !cfg.sub_bass.cutoff_hz.is_finite()
        || cfg.sub_bass.cutoff_hz <= 0.0
        || cfg.sub_bass.cutoff_hz > max_cutoff
    {
        return Err(format!(
            "sub_bass.cutoff_hz 必须落在 (0, {max_cutoff}] 之间，收到 {}",
            cfg.sub_bass.cutoff_hz
        ));
    }
    let one_pole_alpha = |hz: f64| -> f64 {
        1.0 - (-2.0 * std::f64::consts::PI * hz / sample_rate).exp()
    };

    Ok(Phase2Params {
        left_gain,
        right_gain,
        left_delay_samples,
        right_delay_samples,
        crossfeed_mode: cfg.crossfeed_mode,
        crossfeed_k,
        crossfeed_alpha,
        crossfeed_delay_int,
        crossfeed_delay_frac,
        stereo_width: cfg.stereo_width,
        auto_preamp: cfg.auto_preamp,
        limiter_release: release_coeff(0.3, sample_rate),
        peak_decay: peak_decay(sample_rate),
        rms_alpha: release_coeff(0.1, sample_rate),
        limiter: cfg.limiter.enabled,
        limiter_ceiling: db_to_linear(cfg.limiter.ceiling_db),
        limiter_threshold: db_to_linear(cfg.limiter.threshold_db),
        limiter_ratio: cfg.limiter.ratio.max(1.0),
        limiter_cream_release: release_coeff(0.12, sample_rate),
        loudness: cfg.loudness.enabled,
        loudness_amount: cfg.loudness.amount.clamp(0.0, 1.0),
        loudness_low_alpha: one_pole_alpha(120.0),
        loudness_high_alpha: one_pole_alpha(6_000.0),
        tube_warmth: cfg.tube_warmth.enabled,
        tube_drive: cfg.tube_warmth.drive.clamp(0.0, 1.0),
        sub_bass: cfg.sub_bass.enabled,
        sub_bass_amount: cfg.sub_bass.amount.clamp(0.0, 1.0),
        sub_bass_low_alpha: one_pole_alpha(cfg.sub_bass.cutoff_hz),
        sub_bass_high_alpha: one_pole_alpha((cfg.sub_bass.cutoff_hz * 1.6).max(40.0)),
    })
}

impl Chain {
    /// 把配置编译成滤波器。`sample_rate` 决定频率映射（配置本身不含采样率，
    /// 同一条配置可以在 44.1k / 48k 两个流上各自实例化）。
    pub fn build(cfg: &ChainConfig, sample_rate: f64) -> Result<Chain, String> {
        let stages = build_stages(&cfg.filters, sample_rate, "")?;
        // 条件段：then / else 各编一串系数。**这里只编系数** —— 哪条声道该跑哪一串，
        // 要等 `ChainRuntime::new` 拿到声道数。
        let mut cond = Vec::with_capacity(cfg.cond_blocks.len());
        for (bi, b) in cfg.cond_blocks.iter().enumerate() {
            let at = format!("if_else 第 {} 个块（声道 {}）", bi + 1, b.channel);
            cond.push(CondStage {
                channel: b.channel,
                then_stages: build_stages(&b.then, sample_rate, &format!("{at} 的 then"))?,
                else_stages: build_stages(&b.else_filters, sample_rate, &format!("{at} 的 else"))?,
            });
        }
        // 延迟样本数：`delay_ms` 已由 config 校验过范围，这里再挡一道「程序化调用绕过
        // config」传进来的非法值；按**音频自己的采样率**换算（配置不含采样率）。
        if !cfg.delay_ms.is_finite() || cfg.delay_ms < 0.0 {
            return Err(format!("delay_ms 非法：{}", cfg.delay_ms));
        }
        let delay_samples = (cfg.delay_ms / 1000.0 * sample_rate).round() as usize;
        // ── Phase 2：与 `delay_ms` **同一道**防御 —— config 层已校验过，这里挡的是
        // 「程序化调用（将来的 AI / 面板）绕过 config」传进来的非法值。区间与 config
        // 用的是同一套口径（`check_range`），不另立一份数字。
        if !sample_rate.is_finite() || sample_rate <= 0.0 {
            return Err(format!("采样率非法：{sample_rate}"));
        }
        crate::config::check_range("balance", cfg.balance, -1.0, 1.0)?;
        crate::config::check_range("left_damping_db", cfg.left_damping_db, -MAX_DAMPING_DB, 0.0)?;
        crate::config::check_range("right_damping_db", cfg.right_damping_db, -MAX_DAMPING_DB, 0.0)?;
        crate::config::check_range("left_delay_us", cfg.left_delay_us, 0.0, MAX_STEREO_DELAY_US)?;
        crate::config::check_range("right_delay_us", cfg.right_delay_us, 0.0, MAX_STEREO_DELAY_US)?;
        crate::config::check_range("crossfeed_strength", cfg.crossfeed_strength, 0.0, 1.0)?;
        crate::config::check_range("stereo_width", cfg.stereo_width, 0.0, MAX_STEREO_WIDTH)?;
        let p2 = build_phase2(cfg, sample_rate)?;
        // 卷积的 IR：**在这里读盘**（配置层不碰文件系统，而校验单声道 / 采样率又必须知道
        // 渲染流的采样率）。读不出来 / 不匹配就整条链编不出来 —— 比「渲染到一半才发现」早。
        let ir = match &cfg.convolution {
            None => None,
            Some(path) => Some(crate::convolution::load_ir(path, sample_rate)?),
        };
        Ok(Chain {
            preamp: db_to_linear(cfg.preamp_db),
            preamp_db: cfg.preamp_db,
            sample_rate,
            stages,
            delay_samples,
            copies: cfg.channel_copy.clone(),
            ir,
            cond,
            p2,
        })
    }

    pub fn stages(&self) -> &[Biquad] {
        &self.stages
    }

    /// 卷积用的脉冲响应（`None` = 这条链不做卷积）。
    ///
    /// ⚠️ **`response()` / `response_db()` / `process_sample()` 都不含卷积，也不含条件段**
    ///（If / Else）：前者没有解析参照物，后者是**按声道**的（那两个测量通路是单声道路径）。
    /// 那条 ±0.1dB 的判据只覆盖参数段（preamp + 双二阶 + GraphicEQ 展开段）。卷积自己的
    /// 正确性由 `convolution` 模块拿「朴素直接卷积」对拍钉死；条件段由 `ChainRuntime` 的
    /// 逐声道单测钉死（喂两个不同信号、逐位比对）。真正渲染（`render`）才会把它们用上。
    pub fn ir(&self) -> Option<&[f64]> {
        self.ir.as_deref()
    }

    /// preamp（dB）。单独留着而不是从线性值反算 —— 反算会引入 `log10` 的舍入，
    /// 而「理论总增益 = preamp + 各段之和」这条等式要能被精确断言。
    pub fn preamp_db(&self) -> f64 {
        self.preamp_db
    }

    /// 整条链在某个频点的**理论**增益（dB）：preamp + 各段解析式之和。
    ///
    /// 这是 `response()`（实测）的参照物，也是 t9 那条验收断言的另一半。
    pub fn response_db(&self, freq_hz: f64, sample_rate: f64) -> f64 {
        self.preamp_db
            + self
                .stages
                .iter()
                .map(|c| c.response_db(freq_hz, sample_rate))
                .sum::<f64>()
    }

    /// **某一条声道**在某个频点的理论增益（dB）—— 就是 `response_db` 再加上这条声道
    /// 命中的条件段分支（`channel` 相等走 `then`，否则走 `else`）。
    ///
    /// 面板的「通道槽」画曲线要用它：用户在通道 L 那一槽里调 EQ 时，该看到的是
    /// **这条声道真正会发出来的那条响应**（全局链 + 这条声道的分支），而不是全局那一条。
    /// 不含卷积 —— 同 `response_db`（卷积没有解析参照物，理由见 `ir()` 的注释）。
    ///
    /// ⚠️ 条件段语义是「**逐块**判断」：某个块没命中本声道时，它的 `else` 也会作用到本声道
    /// —— 所以这里是**遍历全部块**、而不是只找 channel 相等的那一个。
    pub fn response_db_for_channel(&self, freq_hz: f64, sample_rate: f64, channel: usize) -> f64 {
        let mut db = self.response_db(freq_hz, sample_rate);
        for b in &self.cond {
            let stages = if b.channel == channel {
                &b.then_stages
            } else {
                &b.else_stages
            };
            db += stages
                .iter()
                .map(|c| c.response_db(freq_hz, sample_rate))
                .sum::<f64>();
        }
        db
    }

    /// 整条链的**实测**频响（喂一遍单位脉冲 → FFT）。判据口径见 `measure` 模块。
    pub fn response(&self, sample_rate: f64, fft_len: usize) -> Result<Response, String> {
        let mut states = vec![State::default(); self.stages.len()];
        measure::response_by_impulse(
            |x| self.process_sample(&mut states, x),
            sample_rate,
            fft_len,
        )
    }

    /// 单声道逐样本。`states` 每段滤波器一份（长度 = 链长）。
    pub fn process_sample(&self, states: &mut [State], x: f64) -> f64 {
        debug_assert_eq!(states.len(), self.stages.len(), "每段滤波器各要一份状态");
        let mut y = x * self.preamp;
        for (c, st) in self.stages.iter().zip(states.iter_mut()) {
            y = c.process(st, y);
        }
        y
    }

    /// 处理一整块**交错**样本（原地）。`states` 长度必须是 `channels × 链长`。
    ///
    /// **每个通道各持一份状态** —— 共享状态会把左右声道串起来（左边先响，
    /// 右边听到的是左边的尾巴），这种错在单声道素材上完全看不出来。
    ///
    /// ⚠️ 本方法**不含延迟与声道复制**（那两样要自己的缓冲，见 `ChainRuntime`）。
    /// 它保留下来是给「只要幅度」的通路用的（`response()` 那条冲激测量），
    /// 而延迟 / 复制只改相位与路由、不改幅度 —— 于是那条判据不受影响。
    /// **真正渲染请用 `ChainRuntime`**（`render()` 已经切过去了）。
    pub fn process_block(
        &self,
        states: &mut [State],
        block: &mut [f64],
        channels: usize,
    ) -> Result<(), String> {
        if channels == 0 {
            return Err("声道数必须为正".to_string());
        }
        if !block.len().is_multiple_of(channels) {
            return Err(format!(
                "样本个数 {} 不是声道数 {channels} 的整数倍",
                block.len()
            ));
        }
        let n = self.stages.len();
        if states.len() != channels * n {
            return Err(format!(
                "状态槽位数 {} 应为 声道数 × 段数 = {}",
                states.len(),
                channels * n
            ));
        }

        for frame in block.chunks_mut(channels) {
            for (ch, x) in frame.iter_mut().enumerate() {
                let base = ch * n;
                let mut y = *x * self.preamp;
                for (i, c) in self.stages.iter().enumerate() {
                    y = c.process(&mut states[base + i], y);
                }
                *x = y;
            }
        }
        Ok(())
    }
}

/// **运行期状态**：每声道的滤波器状态 + 每声道一条延迟线 + 声道复制。
///
/// 为什么必须有它：`process_sample(states, x)` 的 `states` 是 `声道数 × 段数` 的定长
/// `State` 切片 —— 装不下「每声道一条任意长度的延迟线」，也没有「声道路由」的位置。
/// 延迟与声道复制（EAPO 的 `Delay` / channel copy）是**有自己缓冲**的效果，状态必须挂在
/// runtime 上。`Chain` 保持「只有系数」，于是同一条链可被多条 runtime 复用（不同音频 /
/// 不同声道数各自实例化）。
///
/// 处理顺序：① preamp → ② 各段双二阶 → ②′ 条件段（If / Else，按声道）→ ③ 延迟 →
/// ④ 声道复制。
#[derive(Debug, Clone)]
pub struct ChainRuntime {
    stages: Vec<Biquad>,
    preamp: f64,
    channels: usize,
    /// `channels × stages` 个双二阶状态。
    states: Vec<State>,
    /// 延迟线长度（帧）；0 = 不延迟，此时 `delay_buf` 为空。
    delay_samples: usize,
    /// `channels × delay_samples` 的环形缓冲（`delay_samples == 0` 时为空）。
    delay_buf: Vec<Vec<f64>>,
    delay_pos: usize,
    copies: Vec<(usize, usize)>,
    /// 条件段（If / Else）。条件是**静态（按声道）**的 ⇒ 每条声道固定跑其中一支，
    /// 在 `new` 里就能定下来，逐样本不做任何判断。
    cond: Vec<CondStage>,
    /// `channels × per_channel_cond_slots` 个条件段状态。
    cond_states: Vec<State>,
    /// 每条声道给条件段预留的状态槽数（= 各块 `then` + `else` 长度之和；两边都留，
    /// 因为不同声道可能各命中一边）。
    per_channel_cond_slots: usize,
    // ── 实时参数平滑（每个样本各走一步，见 `Smoother`）──
    //
    // **这几项以前是逐样本直接乘的常量**：宿主线程把新配置写进来的那一刻，输出会
    // 出现一个台阶（click），连续拖动就是一串台阶（zipper noise）。现在每个参数
    // 背后都是一个平滑器，`set_*` 只换目标，逐样本走斜坡。
    //
    // 到达稳态后 `Smoother::next()` 的分支为假 ⇒ 中性参数仍逐位直通（那几条
    // 「空链逐位一致」的测试没有因此放松）。
    /// preamp，**dB 域**（线性域插值会让 -30dB 那一段听上去卡住）。
    preamp_smooth: Smoother,
    /// 左右声道增益 —— 平衡与本声道 damping 已乘在里面。
    left_gain_smooth: Smoother,
    right_gain_smooth: Smoother,
    /// 立体声宽度（线性域，1.0 = 中性）。
    width_smooth: Smoother,
    /// 出链增益的平滑器。**存的是线性值** —— `ChainConfig` 里没有独立的「输出增益」
    /// 字段，唯一的增益 / 余量旋钮是 `preamp_db`，它在 ① 里已经走过自己的 dB 斜坡。
    /// 这里守住的是「入链那一刻的 preamp 快照」：`ChainRuntime::preamp` 被直接改写
    ///（宿主那条裸字段通路）时，斜坡就是「旧快照 → 新 preamp」，不会是一声台阶。
    output_gain_smooth: Smoother,
    /// 交叉馈送的混合量 `k`（线性域，0 = 不馈送）。每样本按「本样本的 k」折算归一化，
    /// 于是开 / 关的路由与 `k` 的斜坡同步、不会在中间态把电平抬起来。
    crossfeed_k_smooth: Smoother,
    /// 主启用 / 旁通的交叉淡化（0.0 = 原信号、1.0 = 整条链）。
    /// **必须淡化**：直接切会把「处理后的样本」与「输入样本」之间的差值原样变成台阶。
    enable_mix: Smoother,
    /// Phase 2 参数（`Chain::p2` 的副本，同样在 `build` 里预换算好）。
    p2: Phase2Params,
    // ── Phase 2 运行期状态（全部在 `new` 里按需预分配，逐样本零分配）──
    /// 单边微秒延迟的环形缓冲：`[ch0, ch1]`。对应单边延迟为 0 时该条为空。
    stereo_delay_buf: [Vec<f64>; 2],
    stereo_delay_pos: [usize; 2],
    /// 交叉馈送的一阶低通状态（`y += alpha * (x - y)`）。
    cf_lp_l: f64,
    cf_lp_r: f64,
    /// JanMeier 的「直通侧」低通：它的两条路径都过一阶低通（标准的两级网络）。
    cf_direct_lp_l: f64,
    cf_direct_lp_r: f64,
    /// 交叉馈送的延迟缓冲：`[ch0, ch1]`（存**低通后**的本侧信号）。`crossfeed_k == 0` 时为空。
    cf_buf: [Vec<f64>; 2],
    cf_pos: usize,
    /// 限幅器当前增益（1.0 = 不衰减）与它折算出的衰减量。
    limiter_gain: f64,
    auto_preamp_reduction_db: f64,
    // ── 新增 4 枚效果器（逐声道状态，全部在 `new` 里按声道数预分配）──
    /// 限幅与动态压缩的平滑包络（线性增益，1.0 = 不压缩）。
    cream_limiter_gain: f64,
    /// 超低频激励：基频低通 / 谐波高通的一阶状态。
    sub_lp: Vec<f64>,
    sub_hp: Vec<f64>,
    /// 等响度补偿：低频 / 高频提取的一阶状态。
    loud_lp: Vec<f64>,
    loud_hp: Vec<f64>,
    /// 电子管染色：一阶直流阻断器状态（消除不对称削波产生的直流偏置）。
    tube_dc_x: Vec<f64>,
    tube_dc_y: Vec<f64>,
    // ── 电平表 ──
    peak_l: f64,
    peak_r: f64,
    ms_l: f64,
    ms_r: f64,
    clipped_samples: u64,
}

impl ChainRuntime {
    pub fn new(chain: &Chain, channels: usize) -> Result<ChainRuntime, String> {
        if channels == 0 {
            return Err("声道数必须为正".to_string());
        }
        for &(from, to) in &chain.copies {
            if from >= channels || to >= channels {
                return Err(format!(
                    "声道复制的下标越界：{from}→{to}（当前 {channels} 个声道）"
                ));
            }
        }
        // 条件段的声道下标同理：越界 = 这个块永远不命中（一个**静默失效**的配置）。
        // 在这里挡住，而不是让它悄悄什么也不做。
        for (bi, b) in chain.cond.iter().enumerate() {
            if b.channel >= channels {
                return Err(format!(
                    "if_else 第 {} 个块的条件声道越界：{}（当前 {channels} 个声道）",
                    bi + 1,
                    b.channel
                ));
            }
        }
        let per_channel_cond_slots = chain
            .cond
            .iter()
            .map(|b| b.then_stages.len() + b.else_stages.len())
            .sum::<usize>();
        let states = vec![State::default(); channels * chain.stages.len()];
        let cond_states = vec![State::default(); channels * per_channel_cond_slots];
        let (delay_buf, delay_samples) = if chain.delay_samples > 0 {
            (
                vec![vec![0.0; chain.delay_samples]; channels],
                chain.delay_samples,
            )
        } else {
            (Vec::new(), 0)
        };
        // ── Phase 2 的缓冲：只在**真的要用**时分配（中性配置 ⇒ 一点内存都不占，
        // 逐样本那边也直接跳过）。环形缓冲多留一格，插值时「最老的那个」始终存在。
        let stereo_len = |d: f64| -> usize {
            if channels >= 2 && d > 0.0 {
                d.floor() as usize + 2
            } else {
                0
            }
        };
        let cf_len = if channels >= 2 && chain.p2.crossfeed_k > 0.0 {
            chain.p2.crossfeed_delay_int + 2
        } else {
            0
        };
        // 平滑器**从当前参数起步**（不是从 0 起步）：新建的 runtime 第一次出声就是
        // 稳态值，不会有一段「从静音爬上来」的淡入。速率由采样率决定 —— 同一条配置
        // 在 44.1k / 48k 两条流上各自实例化，平滑秒数相同、样本数不同。
        let sr = chain.sample_rate;
        Ok(ChainRuntime {
            stages: chain.stages.clone(),
            preamp: chain.preamp,
            channels,
            states,
            delay_samples,
            delay_buf,
            delay_pos: 0,
            copies: chain.copies.clone(),
            cond: chain.cond.clone(),
            cond_states,
            per_channel_cond_slots,
            preamp_smooth: Smoother::db(chain.preamp_db, sr),
            output_gain_smooth: Smoother::linear(chain.preamp, sr),
            left_gain_smooth: Smoother::linear(chain.p2.left_gain, sr),
            right_gain_smooth: Smoother::linear(chain.p2.right_gain, sr),
            width_smooth: Smoother::linear(chain.p2.stereo_width, sr),
            crossfeed_k_smooth: Smoother::linear(chain.p2.crossfeed_k, sr),
            enable_mix: Smoother::linear(1.0, sr),
            p2: chain.p2.clone(),
            stereo_delay_buf: [
                vec![0.0; stereo_len(chain.p2.left_delay_samples)],
                vec![0.0; stereo_len(chain.p2.right_delay_samples)],
            ],
            stereo_delay_pos: [0, 0],
            cf_lp_l: 0.0,
            cf_lp_r: 0.0,
            cf_direct_lp_l: 0.0,
            cf_direct_lp_r: 0.0,
            cf_buf: [vec![0.0; cf_len], vec![0.0; cf_len]],
            cf_pos: 0,
            limiter_gain: 1.0,
            auto_preamp_reduction_db: 0.0,
            cream_limiter_gain: 1.0,
            sub_lp: vec![0.0; channels],
            sub_hp: vec![0.0; channels],
            loud_lp: vec![0.0; channels],
            loud_hp: vec![0.0; channels],
            tube_dc_x: vec![0.0; channels],
            tube_dc_y: vec![0.0; channels],
            peak_l: 0.0,
            peak_r: 0.0,
            ms_l: 0.0,
            ms_r: 0.0,
            clipped_samples: 0,
        })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// 这条 runtime 的平滑时间常数（秒）。面板 / 测试用它判断「一次改参数要几毫秒听见」。
    pub fn smoothing_tau_secs(&self) -> f64 {
        SMOOTHING_TAU_SECS
    }

    /// 改 preamp（dB）。**只换目标**，输出按 ~5ms 的斜坡过去 —— 不会有一声 click。
    pub fn set_preamp_db(&mut self, db: f32) -> Result<(), String> {
        let db = db as f64;
        if !db.is_finite() || db.abs() > MAX_PREAMP_DB {
            return Err(format!(
                "preamp_db 必须是 ±{MAX_PREAMP_DB} dB 内的有限值，收到 {db}"
            ));
        }
        // `self.preamp` 是「上一个稳态」的线性值 —— 出链那一段靠它做斜坡起点，
        // 所以**先**推快照，再换目标与稳态值。
        self.output_gain_smooth.snap(self.preamp);
        self.preamp_smooth.set(db);
        self.preamp = db_to_linear(db);
        Ok(())
    }

    /// 当前的 preamp（dB，平滑后的**目标**值 —— 也就是用户设的那个数）。
    pub fn preamp_db(&self) -> f64 {
        self.preamp_smooth.target()
    }

    /// 出链增益（dB，线性域平滑的那个值的 dB 口径）。稳态下它恒等于 `preamp_db`：
    /// 两者是**同一个旋钮**的两端，拆成两个独立 API 只会让「总增益 = 谁乘谁」说不清。
    pub fn output_gain_db(&self) -> f64 {
        amp_to_db(self.output_gain_smooth.current())
    }

    /// 改左右声道增益（线性，已含平衡与本声道 damping 的语义 —— 直接给上下限 0..=1）。
    /// 遮蔽交叉馈送 / 宽度的中性值 1.0 就是「不动这条声道」。
    pub fn set_channel_gains(&mut self, left: f32, right: f32) -> Result<(), String> {
        let (l, r) = (left as f64, right as f64);
        crate::config::check_range("left_gain", l, 0.0, 1.0)?;
        crate::config::check_range("right_gain", r, 0.0, 1.0)?;
        self.left_gain_smooth.set(l);
        self.right_gain_smooth.set(r);
        Ok(())
    }

    /// 改立体声宽度（0 = 单声道、1 = 中性）。
    pub fn set_stereo_width(&mut self, width: f32) -> Result<(), String> {
        let w = width as f64;
        crate::config::check_range("stereo_width", w, 0.0, MAX_STEREO_WIDTH)?;
        self.width_smooth.set(w);
        Ok(())
    }

    /// 改交叉馈送的混合量 `k`（0..=1；0 = 关）。路由（延迟缓冲 / 低通是否在跑）
    /// 由 `new` 按初始配置分配，**开一条全新的网络仍然要重建 runtime**；
    /// 这里管的是「已经在跑的那条网络」的混合量斜坡。
    pub fn set_crossfeed_k(&mut self, k: f32) -> Result<(), String> {
        let k = k as f64;
        crate::config::check_range("crossfeed_k", k, 0.0, 1.0)?;
        self.crossfeed_k_smooth.set(k);
        Ok(())
    }

    /// 主启用 / 旁通。`false` ⇒ 输出按斜坡回到**输入**，`true` ⇒ 回到整条链的结果。
    ///
    /// 这是**运行期**开关，不是配置字段：配置里没有 `enabled` 这一项（老配置仍然逐位
    /// 直通），旁通属于「宿主 / 面板此刻的状态」。淡化长度与其它参数同一个 ~5ms ——
    /// 直接切会在切点上留下一声爆音。
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enable_mix.set(if enabled { 1.0 } else { 0.0 });
    }

    /// 当前是否启用（看的是**目标**，斜坡还没走完时也叫启用）。
    pub fn enabled(&self) -> bool {
        self.enable_mix.target() > 0.5
    }

    /// 旁通淡化的当前权重（0..=1）。测试与面板调试用；稳态时严格是 0 或 1。
    pub fn bypass_mix(&self) -> f64 {
        self.enable_mix.current()
    }

    /// 一次参数改动**是否已经落到位**（全部平滑器都到了目标）。
    pub fn params_settled(&self) -> bool {
        self.preamp_smooth.is_settled()
            && self.output_gain_smooth.is_settled()
            && self.left_gain_smooth.is_settled()
            && self.right_gain_smooth.is_settled()
            && self.width_smooth.is_settled()
            && self.crossfeed_k_smooth.is_settled()
            && self.enable_mix.is_settled()
    }

    /// 把所有平滑器**立刻**钉到目标（不发声时用：初始化 / 换流 / 测试里「先跳到稳态」）。
    /// 与 `set_*` 的区别就是「有没有斜坡」。
    pub fn settle_params(&mut self) {
        for s in [
            &mut self.preamp_smooth,
            &mut self.left_gain_smooth,
            &mut self.right_gain_smooth,
            &mut self.width_smooth,
            &mut self.crossfeed_k_smooth,
            &mut self.enable_mix,
        ] {
            let t = s.target();
            s.snap(t);
        }
        // 出链快照单独处理：它的**目标**永远是「现行的 preamp」（见 `output_gain_step`），
        // 而 preamp 可以是被外部裸字段直接改掉的，此刻 `preamp_smooth.target()` 跟不上它。
        self.output_gain_smooth.snap(self.preamp);
    }

    /// 处理**一帧**（`frame.len()` 必须等于声道数），原地改。
    pub fn process_frame(&mut self, frame: &mut [f64]) -> Result<(), String> {
        if frame.len() != self.channels {
            return Err(format!(
                "一帧应有 {} 个样本，收到 {}",
                self.channels,
                frame.len()
            ));
        }
        // 旁通淡化的参照：**输入帧**。`enable_mix` 在 1.0（稳态启用）时下面这些拷贝
        // 根本不做 —— 逐位直通那条判据靠的就是这个分支，而不是靠算术上恰好相等。
        let mix = self.enable_mix.next();
        let bypass_ref: [f64; 2] = if self.channels >= 2 && mix < 1.0 {
            [frame[0], frame[1]]
        } else {
            [0.0, 0.0]
        };
        // ① preamp：**平滑后的 dB → 线性**，每个样本走一小步（斜坡，不是台阶）。
        // `preamp` 字段是「斜坡终点」，由 `set_preamp_db` / 外部裸字段改写；平滑器逐样本
        // 逼近它。到位时才直接用字段值（省掉逐样本一次 `powf`）。**不要**在这里用
        // `self.preamp` 盖掉斜坡 —— 那就是一步跳到底。
        // 判据用 `is_settled()` 而不是「`current` 是不是等于 `db_linear_to_db(preamp)`」：
        // `db_to_linear` 与它的逆不是一对逐位互逆的运算，反算出来的 dB 会比目标差一个
        // 末位，那样「已经到位」就永远判不出来，斜坡的尾巴会一直拖下去。
        let preamp_db = self.preamp_smooth.next();
        let preamp = if self.preamp_smooth.is_settled() {
            self.preamp
        } else {
            db_to_linear(preamp_db)
        };
        // ② + ②′：各段双二阶、条件段（每声道各持一份状态）
        let n = self.stages.len();
        for (ch, x) in frame.iter_mut().enumerate() {
            let base = ch * n;
            let mut y = *x * preamp;
            for (i, c) in self.stages.iter().enumerate() {
                y = c.process(&mut self.states[base + i], y);
            }
            // ②′ 条件段（If / Else）：这条声道该走 then 还是 else 是**静态**的
            //（`new` 已校验过声道下标），逐样本只做「跑哪一串」这个查表。
            let mut slot = ch * self.per_channel_cond_slots;
            for b in &self.cond {
                let stages = if b.channel == ch { &b.then_stages } else { &b.else_stages };
                for (i, c) in stages.iter().enumerate() {
                    y = c.process(&mut self.cond_states[slot + i], y);
                }
                slot += b.then_stages.len() + b.else_stages.len();
            }
            *x = y;
        }
        // ③ 延迟（所有声道同量；环形缓冲：先读最老的、再写入当前）
        if self.delay_samples > 0 {
            let pos = self.delay_pos;
            for (ch, sample) in frame.iter_mut().enumerate() {
                let buf = &mut self.delay_buf[ch];
                std::mem::swap(&mut buf[pos], sample);
            }
            self.delay_pos = (pos + 1) % self.delay_samples;
        }
        // ④ 声道复制：**先取快照再写**，于是 `0→1, 1→2` 这类链式复制与遍历顺序无关。
        //    快照用**定长数组**：原来这里是 `frame.to_vec()`（每声道复制一次分配），
        //    在实时通路上就是一次堆抖动 —— 而 `process_frame` 的契约是零分配。
        //    超过 2 声道的流不做复制（配置校验不覆盖那种形态，这里给一个确定的答案）。
        if !self.copies.is_empty() && self.channels <= 2 {
            let src = [frame[0], frame[1]];
            for &(from, to) in &self.copies {
                frame[to] = src[from];
            }
        }
        // ⑤⑥⑦⑧ 只在立体声上成立；单声道素材原样走下去。
        if self.channels >= 2 {
            let p2 = self.p2;
            let mut l = frame[0];
            let mut r = frame[1];
            // 阶段判定在阶段块内逐条做（本轮零分配：没有 `to_vec`、没有临时 Vec）。
            let ok = self.check_shapes()?;
            debug_assert!(ok);
            // ⑤ 平衡与单边衰减（纯增益）—— 左右各自平滑，互不影响。
            let gl = self.left_gain_smooth.next();
            let gr = self.right_gain_smooth.next();
            if gl != 1.0 {
                l *= gl;
            }
            if gr != 1.0 {
                r *= gr;
            }
            // ⑥ 单边微秒延迟：分数样本 ⇒ 环形缓冲 + 线性插值（不是先取整 ——
            // 1us 在 48k 下是 0.048 个样本，取整就等于什么也没做）。
            if !self.stereo_delay_buf[0].is_empty() {
                l = self.delay_fractional(0, l, p2.left_delay_samples);
            }
            if !self.stereo_delay_buf[1].is_empty() {
                r = self.delay_fractional(1, r, p2.right_delay_samples);
            }
            // ⑦ 交叉馈送：本侧信号过低通 + 延迟，按 k 混进对侧，整体除以 (1 + k)。
            //    `k` 走斜坡：关掉馈送时缓冲里仍有历史（否则斜坡停在一半），归一化
            //    按**本样本的 k** 算 —— 于是单声道直流增益恒为 1，没有中间态超调。
            let k = self.crossfeed_k_smooth.next();
            if k > 0.0 && !self.cf_buf[0].is_empty() {
                let (nl, nr) = self.crossfeed_frame(l, r, k);
                l = nl;
                r = nr;
            }
            // ⑧ 立体声宽度（Mid / Side）：M = (L+R)/2、S = (L−R)/2，S 乘宽度。
            let width = self.width_smooth.next();
            if (width - 1.0).abs() > 1e-12 {
                let m = 0.5 * (l + r);
                let s = 0.5 * (l - r) * width;
                l = m + s;
                r = m - s;
            }
            // ⑧′ 出链增益（线性目标 → 现行 preamp 的斜坡）。稳态时快照等于当前 preamp、
            //     比值为 1 —— 那一步**整段跳过**，逐位直通不受影响。
            let g = self.output_gain_step();
            if g != 1.0 {
                l *= g;
                r *= g;
            }
            frame[0] = l;
            frame[1] = r;
            // ⑧″ 旁通交叉淡化：`out = 输入 + mix·(处理 − 输入)`。mix == 1 时**整段跳过**
            //     —— 稳态启用是零开销、且与没有这个功能时的输出逐位相同。
            if mix < 1.0 {
                frame[0] = bypass_ref[0] + mix * (frame[0] - bypass_ref[0]);
                frame[1] = bypass_ref[1] + mix * (frame[1] - bypass_ref[1]);
            }
        } else {
            // 单声道：没有宽度 / 平衡 / 交叉馈送可言，但出链增益与旁通同样生效。
            let g = self.output_gain_step();
            if g != 1.0 {
                frame[0] *= g;
            }
            if mix < 1.0 {
                frame[0] = bypass_ref[0] + mix * (frame[0] - bypass_ref[0]);
            }
        }
        // ⑨ 自动预增益限幅器（全声道统一，避免单声道 / 多声道漏掉）：
        // 瞬时起音、指数释放；未超上限且当前无衰减时逐位直通。
        if self.p2.auto_preamp {
            let peak = frame.iter().map(|s| s.abs()).fold(0.0_f64, f64::max);
            if peak * self.limiter_gain > LIMITER_CEILING {
                self.limiter_gain = LIMITER_CEILING / peak;
            } else {
                let target = if peak > LIMITER_CEILING {
                    LIMITER_CEILING / peak
                } else {
                    1.0
                };
                self.limiter_gain += self.p2.limiter_release * (target - self.limiter_gain);
            }
            self.auto_preamp_reduction_db = if self.limiter_gain < 1.0 {
                -20.0 * self.limiter_gain.log10()
            } else {
                0.0
            };
            if self.limiter_gain < 1.0 {
                let g = self.limiter_gain;
                for s in frame.iter_mut() {
                    *s *= g;
                }
            }
        }
        // ⑨′ 新增 4 枚效果器：全部「关着就整段跳过」，中性配置仍逐位直通。
        //     顺序：超低频激励 → 电子管染色 → 等响度补偿 → 限幅压缩（最后一道安全阀）。
        if self.p2.sub_bass {
            self.apply_sub_bass(frame);
        }
        if self.p2.tube_warmth {
            self.apply_tube_warmth(frame);
        }
        if self.p2.loudness {
            self.apply_loudness(frame);
        }
        if self.p2.limiter {
            self.apply_limiter(frame);
        }
        // ⑩ 电平表：**在送出链之后**看样本（越界的才叫 clipped）。
        self.update_meter(frame);
        Ok(())
    }

    /// 超低频激励：把截止频率以下的基频做非线性激励，再把新生的高频谐波
    /// 经一阶高通后混回。下潜更清晰而不抬高基频 ⇒ 不轰头。
    fn apply_sub_bass(&mut self, frame: &mut [f64]) {
        let amount = self.p2.sub_bass_amount;
        if amount <= 0.0 {
            return;
        }
        let lp_alpha = self.p2.sub_bass_low_alpha;
        let hp_alpha = self.p2.sub_bass_high_alpha;
        let n = frame.len().min(self.sub_lp.len());
        for i in 0..n {
            let x = frame[i];
            let lp = self.sub_lp[i] + lp_alpha * (x - self.sub_lp[i]);
            self.sub_lp[i] = lp;
            // 对称软剖波产生谐波；减掉原基频只留新生的增量。
            let shaped = (lp * 2.0).tanh() * 0.5;
            let harmonic = shaped - lp;
            let hp_lp = self.sub_hp[i] + hp_alpha * (harmonic - self.sub_hp[i]);
            self.sub_hp[i] = hp_lp;
            frame[i] = x + amount * 0.8 * (harmonic - hp_lp);
        }
    }

    /// 电子管温潦染色：轻微不对称软剖波，偶次谐波润色。
    fn apply_tube_warmth(&mut self, frame: &mut [f64]) {
        let drive = self.p2.tube_drive;
        if drive <= 0.0 {
            return;
        }
        let gain = 1.0 + drive * 3.0;
        let bias = 0.25 * drive;
        let bias_tanh = bias.tanh();
        let makeup = 1.0 + 0.15 * drive;
        let n = frame.len().min(self.tube_dc_x.len());
        for i in 0..n {
            // 抬一个正向偏压再做 tanh，正 / 负半周不对称 ⇒ 偶次谐波为主的润色；
            // 减去静态工作点并过一阶 DC Blocker，彻底消除直流偏置。
            let driven = frame[i] * gain + bias;
            let raw = ((driven.tanh() - bias_tanh) / gain) * makeup;
            let y = raw - self.tube_dc_x[i] + 0.985 * self.tube_dc_y[i];
            self.tube_dc_x[i] = raw;
            self.tube_dc_y[i] = y;
            frame[i] = y;
        }
    }

    /// 等响度补偿：低音量时对低频 / 高频做柔和的一阶架式补偿。
    fn apply_loudness(&mut self, frame: &mut [f64]) {
        let amount = self.p2.loudness_amount;
        if amount <= 0.0 {
            return;
        }
        let low_alpha = self.p2.loudness_low_alpha;
        let high_alpha = self.p2.loudness_high_alpha;
        let n = frame.len().min(self.loud_lp.len());
        for i in 0..n {
            let x = frame[i];
            let low = self.loud_lp[i] + low_alpha * (x - self.loud_lp[i]);
            self.loud_lp[i] = low;
            let hp_lp = self.loud_hp[i] + high_alpha * (x - self.loud_hp[i]);
            self.loud_hp[i] = hp_lp;
            let high = x - hp_lp;
            frame[i] = x + amount * (0.45 * low + 0.25 * high);
        }
    }

    /// 限幅与动态压缩：阈值以上按 ratio 压缩（平滑包络），天花板绝对硬顶。
    fn apply_limiter(&mut self, frame: &mut [f64]) {
        let ceiling = self.p2.limiter_ceiling.max(1e-6);
        let threshold = self.p2.limiter_threshold.min(ceiling).max(1e-6);
        let ratio = self.p2.limiter_ratio.max(1.0);
        let peak = frame.iter().fold(0.0_f64, |m, s| m.max(s.abs()));
        let target = if peak <= threshold {
            1.0
        } else {
            let compressed = threshold * (peak / threshold).powf(1.0 / ratio);
            (compressed / peak).clamp(0.0, 1.0)
        };
        if target < self.cream_limiter_gain {
            // 瞬时起音：不等包络把絃耳峰值放过去。
            self.cream_limiter_gain = target;
        } else {
            self.cream_limiter_gain += self.p2.limiter_cream_release * (target - self.cream_limiter_gain);
        }
        // 天花板硬顶：无论包络怎么走，输出峰值绝不越过 ceiling。
        let ceiling_gain = if peak > ceiling && peak > 0.0 {
            ceiling / peak
        } else {
            1.0
        };
        let g = self.cream_limiter_gain.min(ceiling_gain);
        if g < 1.0 {
            for x in frame.iter_mut() {
                *x *= g;
            }
        }
    }

    /// 一步出链增益（线性）：`ChainRuntime::preamp` 被外部**直接改写**时（宿主那条裸
    /// 字段通路），平滑器记的是「上一个稳态的 preamp」，逐样本走斜坡把它带到新值。
    ///
    /// **只在斜坡有进展时返回非 1.0**：`Smoother::next()` 在到位之后返回的正是目标本身，
    /// 于是 `target / snapshot` 严格为 1.0 —— 中性 / 稳态时这一步被调用方整段跳过，
    /// 逐位直通那条判据不受影响。（斜坡中途拿 `preamp_smooth` 的现值当目标是错的：
    /// 那会把同一段渐变乘两次，实测 −6dB 变成 −12dB。）
    #[inline]
    fn output_gain_step(&mut self) -> f64 {
        // **目标必须跟着 `self.preamp` 走**：这个平滑器的目标域是线性增益，不是 dB。
        // 忘了 `set()` 它会一直朝某个旧目标爬，比值永远到不了 1.0，输出就被多乘一次
        // 不该有的增益（实测 −6dB 变成 −12dB，就是这条踩出来的）。
        self.output_gain_smooth.set(self.preamp);
        let snapshot = self.output_gain_smooth.next();
        let target = self.preamp;
        if snapshot <= 0.0 || !snapshot.is_finite() || !target.is_finite() || target <= 0.0 {
            return 1.0;
        }
        target / snapshot
    }

    #[cfg(debug_assertions)]
    fn check_shapes(&self) -> Result<bool, String> {
        for (i, d) in [
            self.p2.left_delay_samples,
            self.p2.right_delay_samples,
        ]
        .iter()
        .enumerate()
        {
            let buf = &self.stereo_delay_buf[i];
            if !buf.is_empty() && buf.len() < d.floor() as usize + 2 {
                return Err(format!(
                    "单边延迟缓冲太短：声道 {i} 需要 {} 格，实际 {}",
                    d.floor() as usize + 2,
                    buf.len()
                ));
            }
        }
        if !self.cf_buf[0].is_empty() {
            let need = self.p2.crossfeed_delay_int + 2;
            if self.cf_buf[0].len() < need || self.cf_buf[1].len() < need {
                return Err(format!(
                    "交叉馈送缓冲太短：需要 {need} 格，实际 {}/{}",
                    self.cf_buf[0].len(),
                    self.cf_buf[1].len()
                ));
            }
        }
        Ok(true)
    }

    #[cfg(not(debug_assertions))]
    #[inline]
    fn check_shapes(&self) -> Result<bool, String> {
        Ok(true)
    }

    /// 一条声道的**分数样本**延迟（线性插值）。`d` 之前的样本数，小数部分在相邻两格之间加权。
    fn delay_fractional(&mut self, ch: usize, x: f64, d: f64) -> f64 {
        let int = d.floor() as usize;
        let frac = d - int as f64;
        let len = self.stereo_delay_buf[ch].len();
        let pos = self.stereo_delay_pos[ch];
        // 先读「d 个样本之前」的两格，再把当前样本写进去（`int + 1 < len` 由 `new` 保证）。
        let a = self.stereo_delay_buf[ch][(pos + len - int) % len];
        let b = self.stereo_delay_buf[ch][(pos + len - int - 1) % len];
        self.stereo_delay_buf[ch][pos] = x;
        self.stereo_delay_pos[ch] = (pos + 1) % len;
        if frac > 0.0 {
            a * (1.0 - frac) + b * frac
        } else {
            a
        }
    }

    /// 一帧的交叉馈送：返回 `(左, 右)`。
    ///
    /// 网络（两侧对称）：本侧先过一阶低通（`alpha`），再进延迟缓冲；对侧那份按 `k`
    /// 混进来，最后整体 `/(1 + k)` —— 于是单声道（L == R）的直流增益是
    /// `(1 + k)/(1 + k) = 1`，不会因为开了交叉馈送把电平抬起来。
    /// `JanMeier` 的直通路径也过低通（两级网络的标准形态），`ChuMoy` 的直通路径是干的。
    fn crossfeed_frame(&mut self, l: f64, r: f64, k: f64) -> (f64, f64) {
        let p2 = self.p2.clone();
        let alpha = p2.crossfeed_alpha;
        // 混合量 `k` 由调用方逐样本给（平滑后的那一份）；归一化**按本样本的 k 现算**
        // —— 用配置里那个固定的 `crossfeed_norm` 会在斜坡中途算出 (1 + k_t)/(1 + k_0)，
        // 开 / 关的两个瞬间就会有电平跳变（正是要消灭的那种台阶）。
        let norm = 1.0 / (1.0 + k);
        let int = p2.crossfeed_delay_int;
        let frac = p2.crossfeed_delay_frac;

        // 一路一阶低通：`y += alpha * (x - y)`。
        self.cf_lp_l += alpha * (l - self.cf_lp_l);
        self.cf_lp_r += alpha * (r - self.cf_lp_r);
        let lp_l = self.cf_lp_l;
        let lp_r = self.cf_lp_r;

        let len = self.cf_buf[0].len();
        let pos = self.cf_pos;
        let a_l = self.cf_buf[0][(pos + len - int) % len];
        let b_l = self.cf_buf[0][(pos + len - int - 1) % len];
        let a_r = self.cf_buf[1][(pos + len - int) % len];
        let b_r = self.cf_buf[1][(pos + len - int - 1) % len];
        self.cf_buf[0][pos] = lp_l;
        self.cf_buf[1][pos] = lp_r;
        self.cf_pos = (pos + 1) % len;

        let (dl, dr) = if frac > 0.0 {
            (
                a_l * (1.0 - frac) + b_l * frac,
                a_r * (1.0 - frac) + b_r * frac,
            )
        } else {
            (a_l, a_r)
        };

        let direct_l = if p2.crossfeed_mode == CrossfeedMode::JanMeier {
            self.cf_direct_lp_l += alpha * (l - self.cf_direct_lp_l);
            self.cf_direct_lp_l
        } else {
            l
        };
        let direct_r = if p2.crossfeed_mode == CrossfeedMode::JanMeier {
            self.cf_direct_lp_r += alpha * (r - self.cf_direct_lp_r);
            self.cf_direct_lp_r
        } else {
            r
        };

        (
            (direct_l + k * dr) * norm,
            (direct_r + k * dl) * norm,
        )
    }

    /// 电平表：峰值包络（~300ms 释放）、RMS（~100ms 滑动）、越界样本数。
    fn update_meter(&mut self, frame: &[f64]) {
        let decay = self.p2.peak_decay;
        let a = self.p2.rms_alpha;
        let mut clip = 0u64;
        for (ch, s) in frame.iter().enumerate() {
            let v = s.abs();
            if !v.is_finite() {
                continue;
            }
            if v > 1.0 {
                clip += 1;
            }
            let (peak, ms) = if ch == 0 {
                (&mut self.peak_l, &mut self.ms_l)
            } else if ch == 1 {
                (&mut self.peak_r, &mut self.ms_r)
            } else {
                // 2 声道以外没有独立表头；仍然数越界样本。
                continue;
            };
            *peak = v.max(*peak * decay);
            *ms += a * (v * v - *ms);
        }
        self.clipped_samples += clip;
    }

    /// 把所有**运行期状态**清回初始：每声道滤波器状态、条件段状态、延迟线、延迟位置、
    /// Phase 2 的各条缓冲与包络，以及电平表（`clipped_samples` 也归零 —— 它属于
    /// 「这一段音频」，与其它状态同一个口径）。
    ///
    /// **换流 / seek 之后必须调** —— 那些状态属于「上一段音频」，留着会带一声爆音出来
    /// （宿主 `player.rs` 的 `TuningSource::try_seek` 就是唯一调用点）。
    ///
    /// **参数平滑器也一起钉到目标**：seek 之后不该还在走上一段音频里那次改动的斜坡
    ///（那会让「跳到这一段」变成一段迟到的电平变化）。
    pub fn reset(&mut self) {
        for s in self.states.iter_mut() {
            *s = State::default();
        }
        for s in self.cond_states.iter_mut() {
            *s = State::default();
        }
        for buf in self.delay_buf.iter_mut() {
            for v in buf.iter_mut() {
                *v = 0.0;
            }
        }
        self.delay_pos = 0;
        for buf in self.stereo_delay_buf.iter_mut() {
            for v in buf.iter_mut() {
                *v = 0.0;
            }
        }
        for buf in self.cf_buf.iter_mut() {
            for v in buf.iter_mut() {
                *v = 0.0;
            }
        }
        self.stereo_delay_pos = [0, 0];
        self.cf_pos = 0;
        self.cf_lp_l = 0.0;
        self.cf_lp_r = 0.0;
        self.cf_direct_lp_l = 0.0;
        self.cf_direct_lp_r = 0.0;
        self.limiter_gain = 1.0;
        self.auto_preamp_reduction_db = 0.0;
        self.cream_limiter_gain = 1.0;
        for v in self
            .sub_lp
            .iter_mut()
            .chain(self.sub_hp.iter_mut())
            .chain(self.loud_lp.iter_mut())
            .chain(self.loud_hp.iter_mut())
            .chain(self.tube_dc_x.iter_mut())
            .chain(self.tube_dc_y.iter_mut())
        {
            *v = 0.0;
        }
        self.settle_params();
        self.reset_meter();
    }

    /// 当前的**电平快照**（峰值 / RMS 的线性幅度与 dB 两种口径 + 越界样本数）。
    ///
    /// dB 口径以「满量程 = 1.0 = 0 dBFS」为参照；幅度 <= 1e-12 时直接给 -120.0 dB
    ///（`log10(0)` 是 -inf，画表 / 序列化都不认它）。
    pub fn meter_snapshot(&self) -> MeterSnapshot {
        MeterSnapshot {
            peak_l: self.peak_l,
            peak_r: self.peak_r,
            rms_l: self.ms_l.sqrt(),
            rms_r: self.ms_r.sqrt(),
            peak_db_l: amp_to_db(self.peak_l),
            peak_db_r: amp_to_db(self.peak_r),
            rms_db_l: amp_to_db(self.ms_l.sqrt()),
            rms_db_r: amp_to_db(self.ms_r.sqrt()),
            clipped_samples: self.clipped_samples,
            auto_preamp_reduction_db: self.auto_preamp_reduction_db,
        }
    }

    /// 只清电平表（峰值 / RMS / 越界计数 / 限幅器衰减量）。滤波器与延迟线**不动** ——
    /// 「表头归零」不该顺手把音频状态也清掉（那会带一声爆音）。
    pub fn reset_meter(&mut self) {
        self.peak_l = 0.0;
        self.peak_r = 0.0;
        self.ms_l = 0.0;
        self.ms_r = 0.0;
        self.clipped_samples = 0;
        self.limiter_gain = 1.0;
        self.auto_preamp_reduction_db = 0.0;
    }

    /// 处理一整块**交错**样本（原地）。长度必须是声道数的整数倍。
    pub fn process_interleaved(&mut self, block: &mut [f64]) -> Result<(), String> {
        if self.channels == 0 {
            return Err("声道数必须为正".to_string());
        }
        if !block.len().is_multiple_of(self.channels) {
            return Err(format!(
                "样本个数 {} 不是声道数 {} 的整数倍",
                block.len(),
                self.channels
            ));
        }
        for frame in block.chunks_mut(self.channels) {
            self.process_frame(frame)?;
        }
        Ok(())
    }
}

/// 按配置处理一段音频（保持采样率 / 声道数 / 样本格式 / **长度**不变）。
///
/// **采样率取音频自己的那个** —— 配置里不写采样率，就是为了同一条配置能用在
/// 44.1k 与 48k 两条流上。如果某个滤波器的频率在新采样率下越过了 Nyquist，
/// `Chain::build` 会带着段号报错，不会默默算出一段扭曲的曲线。
///
/// 处理顺序：① preamp ② 各段双二阶 ②′ 条件段（If / Else，按声道）③ 延迟 ④ 声道复制
///（这五步在 `ChainRuntime` 里）⑤ **卷积**。卷积放最后：单声道 IR 对每条声道相同，与前面的
/// 延迟 / 声道复制可交换，放最后省一次缓冲；`apply_interleaved` 会把多出的尾巴截掉，
/// 所以长度仍与输入一致。
pub fn render(input: &Audio, cfg: &ChainConfig) -> Result<Audio, String> {
    let channels = input.channels as usize;
    if channels == 0 {
        return Err("音频没有声道".to_string());
    }
    let chain = Chain::build(cfg, input.sample_rate as f64)?;

    let mut out = input.clone();
    // 走 runtime（而不是旧的 `process_block`）：这样**延迟与声道复制也会生效**，
    // 与 `ChainConfig` 的处理顺序一致。
    let mut rt = ChainRuntime::new(&chain, channels)?;
    rt.process_interleaved(&mut out.samples)?;
    // ⑤ 卷积（只有配了 IR 才做）。
    if let Some(ir) = chain.ir() {
        crate::convolution::apply_interleaved(&mut out.samples, channels, ir)?;
    }
    Ok(out)
}

fn db_to_linear(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// 线性幅度 → dBFS。0（或极小值）落到 -120.0，别把 `-inf` 递给调用方。
fn amp_to_db(amp: f64) -> f64 {
    if amp <= 1e-12 {
        -120.0
    } else {
        20.0 * amp.log10()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::biquad::Kind;
    use crate::wav::SampleFormat;

    const FS: u32 = 48000;
    /// 与 `measure` 同一口径的缓冲区长度（理由见那边：判据是 `tail_db`，不是这个数）。
    const N: usize = 32768;

    fn cfg(json: &str) -> ChainConfig {
        ChainConfig::from_json(json, FS as f64).unwrap()
    }

    fn tone(rate: u32, ch: u16, freq: f64, frames: usize, amp: f64) -> Audio {
        let mut samples = Vec::with_capacity(frames * ch as usize);
        for n in 0..frames {
            let v = amp * (2.0 * std::f64::consts::PI * freq * n as f64 / rate as f64).sin();
            for _ in 0..ch {
                samples.push(v);
            }
        }
        Audio {
            sample_rate: rate,
            channels: ch,
            format: SampleFormat::Pcm16,
            samples,
        }
    }

    #[test]
    fn an_empty_chain_is_a_bit_exact_passthrough() {
        // 没有滤波器、preamp 0dB ⇒ 输出与输入逐位相同（不是「近似相同」）。
        // 这条守的是「渲染不能凭空改变素材」——任何多余的乘除都会在这里露出来。
        let a = tone(FS, 2, 997.0, 512, 0.7);
        let out = render(&a, &cfg("{}")).unwrap();
        assert_eq!(out.channels, a.channels);
        assert_eq!(out.sample_rate, a.sample_rate);
        assert_eq!(out.format, a.format);
        assert_eq!(out.samples, a.samples);
    }

    #[test]
    fn preamp_shifts_the_whole_response_by_exactly_its_value() {
        let with = Chain::build(&cfg(r#"{ "preamp_db": -6.0 }"#), FS as f64).unwrap();
        let without = Chain::build(&cfg("{}"), FS as f64).unwrap();

        assert_eq!(with.preamp_db(), -6.0);
        for f in [20.0, 100.0, 1000.0, 15000.0, 20000.0] {
            let d = with.response_db(f, FS as f64) - without.response_db(f, FS as f64);
            assert!((d + 6.0).abs() < 1e-12, "@{f}Hz 的偏移是 {d}dB，应为 −6dB");
        }
    }

    /// **t7 的核心**：把 `measure` 那条 ±0.1dB 的口径从「单个滤波器」升到「整条链」。
    #[test]
    fn the_whole_chain_matches_its_own_theory_within_a_tenth_of_a_db() {
        let cfg = cfg(
            r#"{
                "preamp_db": -3.0,
                "filters": [
                    { "kind": "low_shelf",  "freq_hz": 120,  "gain_db": 4,  "q": 0.7 },
                    { "kind": "peaking",    "freq_hz": 250,  "gain_db": -6, "q": 2.5 },
                    { "kind": "notch",      "freq_hz": 1000, "q": 4 },
                    { "kind": "peaking",    "freq_hz": 2500, "gain_db": 5,  "q": 1.2 },
                    { "kind": "high_shelf", "freq_hz": 9000, "gain_db": -4 },
                    { "kind": "high_pass_1","freq_hz": 30 }
                ]
            }"#,
        );
        let chain = Chain::build(&cfg, FS as f64).unwrap();
        assert_eq!(chain.stages().len(), 6);

        let r = chain.response(FS as f64, N).unwrap();
        assert!(
            r.tail_db < -100.0,
            "冲激响应没衰减干净（tail={}dB）⇒ 这次测量不可信，先加长 fft_len",
            r.tail_db
        );

        let mut comparable = 0usize;
        let mut total = 0usize;
        for (i, &f) in r.freqs.iter().enumerate() {
            total += 1;
            let theory = chain.response_db(f, FS as f64);
            if theory > -60.0 {
                comparable += 1;
                assert!(
                    (r.db[i] - theory).abs() <= 0.1,
                    "@{f:.2}Hz：实测 {}dB vs 理论 {}dB（差 {}dB）",
                    r.db[i],
                    theory,
                    r.db[i] - theory
                );
            } else {
                // 陷波零点邻域：不作深度承诺，但必须确实沉下去了（口径同 `measure`）
                assert!(
                    r.db[i] < -40.0,
                    "@{f:.2}Hz：理论 {theory}dB 但实测只有 {}dB —— 该沉的地方没沉",
                    r.db[i]
                );
            }
        }
        assert!(
            comparable as f64 / total as f64 > 0.9,
            "可比点只占 {:.1}%",
            comparable as f64 / total as f64 * 100.0
        );
    }

    #[test]
    fn each_channel_keeps_its_own_state() {
        // 左右两声道喂**不同的信号**，各自的结果必须与「单独渲染它」逐位一致。
        // 状态一旦被共享，这条立刻挂（而共享状态在单声道素材上根本看不出来）。
        let l = tone(FS, 1, 1000.0, 4000, 0.5);
        let r = tone(FS, 1, 3000.0, 4000, 0.5);
        let mut stereo = l.clone();
        stereo.channels = 2;
        stereo.samples.clear();
        for i in 0..l.samples.len() {
            stereo.samples.push(l.samples[i]);
            stereo.samples.push(r.samples[i]);
        }

        let c = cfg(r#"{ "filters": [{ "kind": "peaking", "freq_hz": 1000, "gain_db": 9, "q": 3 }] }"#);
        let out = render(&stereo, &c).unwrap();
        let out_l = render(&l, &c).unwrap();
        let out_r = render(&r, &c).unwrap();

        assert_eq!(out.samples.len(), stereo.samples.len());
        for i in 0..out_l.samples.len() {
            assert_eq!(out.samples[2 * i], out_l.samples[i], "左声道第 {i} 个样本");
            assert_eq!(out.samples[2 * i + 1], out_r.samples[i], "右声道第 {i} 个样本");
        }
    }

    #[test]
    fn preamp_is_what_keeps_a_boosted_chain_from_clipping() {
        // +12dB 的峰 + 满量程一半的信号 ⇒ 浮点域出来接近 2.0（会削波）。
        // preamp −12dB 把同样的链拉回 0dB 总增益 ⇒ 一个越界样本都不该有。
        // 这就是「preamp 防削波」在 S0 里的**可判形态**。
        let boost = cfg(r#"{ "filters": [{ "kind": "peaking", "freq_hz": 1000, "gain_db": 12, "q": 1.0 }] }"#);
        let trimmed = cfg(
            r#"{ "preamp_db": -12.0,
                 "filters": [{ "kind": "peaking", "freq_hz": 1000, "gain_db": 12, "q": 1.0 }] }"#,
        );
        let input = tone(FS, 1, 1000.0, 4800, 0.5);

        let loud = render(&input, &boost).unwrap();
        assert!(
            loud.clipped_samples() > 0,
            "峰值只有 {} —— 这个用例没造出削波，判据就形同虚设",
            loud.peak()
        );

        let safe = render(&input, &trimmed).unwrap();
        assert_eq!(safe.clipped_samples(), 0, "峰值 {} 仍然越界", safe.peak());
        // 取**后半段**的峰值 —— 开头那一下是滤波器的启动瞬态，不是稳态电平
        let tail = safe.samples[2400..]
            .iter()
            .fold(0.0f64, |m, v| m.max(v.abs()));
        assert!((tail - 0.5).abs() < 0.01, "稳态峰值是 {tail}，应为 0.5");

        // 总增益也要对得上：+12 − 12 = 0dB
        let chain = Chain::build(&trimmed, FS as f64).unwrap();
        assert!(chain.response_db(1000.0, FS as f64).abs() < 1e-9);
    }

    #[test]
    fn build_reports_which_stage_is_the_problem() {
        // 程序化调用（将来的 AI / 面板）绕过了 `config` 的校验，`build` 必须自己站住。
        // 第一段合法、第二段越界 ⇒ 报错必须点名**第二段**。
        let bad = ChainConfig {
            preamp_db: 0.0,
            filters: vec![
                crate::config::Filter {
                    kind: Kind::Peaking,
                    freq_hz: 1000.0,
                    gain_db: 3.0,
                    q: 1.0,
                },
                crate::config::Filter {
                    kind: Kind::Peaking,
                    freq_hz: 24000.0, // == Nyquist
                    gain_db: 3.0,
                    q: 1.0,
                },
            ],
            delay_ms: 0.0,
            channel_copy: Vec::new(),
            convolution: None,
            cond_blocks: Vec::new(),
            ..Default::default()
        };
        let e = Chain::build(&bad, FS as f64).unwrap_err();
        assert!(e.contains("第 2 段"), "{e}");
    }

    #[test]
    fn process_block_rejects_shapes_it_cannot_process() {
        let chain = Chain::build(&cfg(r#"{ "filters": [{ "kind": "notch", "freq_hz": 1000 }] }"#), FS as f64).unwrap();
        let mut block = vec![0.0; 4];

        let mut st = vec![State::default(); 2];
        assert!(chain.process_block(&mut st, &mut block, 0).is_err(), "声道数 0");

        // 5 个样本 / 2 声道 ⇒ 半帧
        let mut block5 = vec![0.0; 5];
        assert!(chain.process_block(&mut st, &mut block5, 2).is_err());

        // 立体声要 2 份状态，这里只有 1 份
        let mut st1 = vec![State::default(); 1];
        assert!(chain.process_block(&mut st1, &mut block, 2).is_err());

        // 正确的形状能过
        assert!(chain.process_block(&mut st, &mut block, 2).is_ok());
    }

    #[test]
    fn render_respects_the_audio_own_sample_rate() {
        // 同一条配置用在 44.1k 上必须能过（配置里没有采样率，就是为了这个）
        let c = cfg(r#"{ "filters": [{ "kind": "high_shelf", "freq_hz": 8000, "gain_db": -3 }] }"#);
        let a = tone(44100, 2, 1000.0, 1000, 0.4);
        let out = render(&a, &c).unwrap();
        assert_eq!(out.sample_rate, 44100);
        assert_eq!(out.samples.len(), a.samples.len());

        // 但 23kHz 在 44.1k 上越过了 Nyquist（22.05k）⇒ 必须报错而不是硬算
        let too_high = cfg(r#"{ "filters": [{ "kind": "notch", "freq_hz": 23000 }] }"#);
        assert!(render(&a, &too_high).is_err());
    }

    // ── 延迟与声道复制（ChainRuntime，2026-10-03）──────────────────

    #[test]
    fn delay_shifts_the_signal_by_exactly_n_samples() {
        // 1ms @48k = 48 样本。单位冲激 ⇒ 第 48 个样本出，前后都是 0。
        let c = cfg(r#"{ "delay_ms": 1.0 }"#);
        let mut a = tone(FS, 1, 1000.0, 256, 0.0); // 全零
        a.samples[0] = 1.0; // 单位冲激
        let out = render(&a, &c).unwrap();
        assert_eq!(out.samples.len(), a.samples.len());
        for i in 0..48 {
            assert!(out.samples[i].abs() < 1e-15, "第 {i} 个样本应为 0");
        }
        assert!((out.samples[48] - 1.0).abs() < 1e-12, "第 48 个样本应为 1，收到 {}", out.samples[48]);
        for i in 49..out.samples.len() {
            assert!(out.samples[i].abs() < 1e-15, "第 {i} 个样本应为 0");
        }
    }

    #[test]
    fn a_zero_delay_is_a_bit_exact_passthrough() {
        let a = tone(FS, 2, 997.0, 512, 0.7);
        let out = render(&a, &cfg(r#"{ "delay_ms": 0 }"#)).unwrap();
        assert_eq!(out.samples, a.samples);
    }

    #[test]
    fn channel_copy_mirrors_one_channel_into_another() {
        // 立体声：L = 1kHz 正弦、R = 全零；把 0→1 复制 ⇒ 两条声道逐位相同。
        let l = tone(FS, 1, 1000.0, 480, 0.5);
        let mut stereo = l.clone();
        stereo.channels = 2;
        stereo.samples.clear();
        for i in 0..l.samples.len() {
            stereo.samples.push(l.samples[i]);
            stereo.samples.push(0.0);
        }
        let out = render(&stereo, &cfg(r#"{ "channel_copy": [ { "from": 0, "to": 1 } ] }"#)).unwrap();
        for i in 0..l.samples.len() {
            assert_eq!(out.samples[2 * i], out.samples[2 * i + 1], "第 {i} 帧左右应相同");
        }
    }

    #[test]
    fn channel_copy_rejects_out_of_range_indices() {
        let chain = Chain::build(
            &cfg(r#"{ "channel_copy": [ { "from": 0, "to": 5 } ] }"#),
            FS as f64,
        )
        .unwrap();
        let e = ChainRuntime::new(&chain, 2).unwrap_err();
        assert!(e.contains("越界"), "{e}");
    }

    #[test]
    fn runtime_rejects_bad_frame_and_block_shapes() {
        let chain = Chain::build(&cfg(r#"{ "filters": [{ "kind": "notch", "freq_hz": 1000 }] }"#), FS as f64).unwrap();
        let mut rt = ChainRuntime::new(&chain, 2).unwrap();
        assert_eq!(rt.channels(), 2);
        // 一帧给 3 个样本
        let mut three = [0.0; 3];
        assert!(rt.process_frame(&mut three).is_err());
        // 5 个样本 / 2 声道 ⇒ 半帧
        let mut block5 = vec![0.0; 5];
        assert!(rt.process_interleaved(&mut block5).is_err());
        // 正确形状能过
        let mut block4 = vec![0.0; 4];
        assert!(rt.process_interleaved(&mut block4).is_ok());
    }

    #[test]
    fn delay_and_copies_leave_the_magnitude_response_alone() {
        // 延迟 / 复制只改相位与路由，不改幅度 —— 频响判据（±0.1dB）不受影响。
        let c = cfg(r#"{ "delay_ms": 2.0, "filters": [ { "kind": "peaking", "freq_hz": 1000, "gain_db": 6, "q": 2 } ] }"#);
        let chain = Chain::build(&c, FS as f64).unwrap();
        assert!((chain.response_db(1000.0, FS as f64) - 6.0).abs() < 1e-9);
    }

    // ── 卷积接入渲染（2026-10-03）────────────────────────────────────

    /// 造一个临时 IR WAV（float32，避免量化误差干扰断言）。
    fn write_ir(name: &str, samples: &[f64], rate: u32, channels: u16) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("lunac-tuning-chain-ir-{}-{name}.wav", std::process::id()));
        let a = Audio {
            sample_rate: rate,
            channels,
            format: SampleFormat::Float32,
            samples: samples.to_vec(),
        };
        crate::wav::write(&p, &a).unwrap();
        p
    }

    /// 把路径拼进配置 JSON（`Debug` 会把反斜杠转义成 `\\`，正好是合法 JSON 字符串）。
    fn cfg_with_ir(p: &std::path::Path) -> ChainConfig {
        cfg(&format!(r#"{{ "convolution": {:?} }}"#, p.to_str().unwrap()))
    }

    #[test]
    fn convolution_with_a_delta_ir_is_a_bit_exact_passthrough() {
        let p = write_ir("delta", &[1.0], FS, 1);
        let a = tone(FS, 2, 997.0, 512, 0.7);
        let out = render(&a, &cfg_with_ir(&p)).unwrap();
        assert_eq!(out.samples.len(), a.samples.len());
        for (x, y) in out.samples.iter().zip(&a.samples) {
            assert!((x - y).abs() < 1e-6, "delta IR 应当直通：{x} vs {y}");
        }
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn convolution_shifts_by_the_ir_delay_without_changing_the_length() {
        // IR = [0,0,1]（右移 2 帧）⇒ 长度不变、冲激落在第 2 帧、末尾尾巴被切掉。
        let p = write_ir("delay2", &[0.0, 0.0, 1.0], FS, 1);
        let mut a = tone(FS, 1, 1000.0, 64, 0.0);
        a.samples[0] = 1.0;
        let out = render(&a, &cfg_with_ir(&p)).unwrap();
        assert_eq!(out.samples.len(), 64, "卷积后长度必须与输入一致");
        assert!(out.samples[0].abs() < 1e-9 && out.samples[1].abs() < 1e-9);
        assert!((out.samples[2] - 1.0).abs() < 1e-6, "第 2 帧应为 1");
        for i in 3..64 {
            assert!(out.samples[i].abs() < 1e-9, "第 {i} 帧应为 0");
        }
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn convolution_scales_the_signal_by_the_ir_gain() {
        // 单点 IR = [0.5] ⇒ 逐样本 ×0.5（乘性增益，位置不动）。
        let p = write_ir("half", &[0.5], FS, 1);
        let a = tone(FS, 1, 997.0, 256, 0.7);
        let out = render(&a, &cfg_with_ir(&p)).unwrap();
        assert_eq!(out.samples.len(), a.samples.len());
        for (x, y) in out.samples.iter().zip(&a.samples) {
            assert!((x - y * 0.5).abs() < 1e-6, "{x} 应为 {}", y * 0.5);
        }
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn convolution_rejects_a_missing_ir_or_a_wrong_rate() {
        // 文件不存在 ⇒ 编链就失败（而不是渲染到一半才发现）
        let c = cfg(r#"{ "convolution": "Z:\\definitely\\missing\\ir.wav" }"#);
        assert!(Chain::build(&c, FS as f64).is_err(), "缺失的 IR 必须报错");

        // 采样率不符 ⇒ 拒绝（本引擎不做重采样）
        let p = write_ir("rate44", &[1.0], 44100, 1);
        let e = Chain::build(&cfg_with_ir(&p), FS as f64).unwrap_err();
        assert!(e.contains("重采样") || e.contains("Hz"), "{e}");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn convolution_is_ignored_by_the_parametric_response_measurement() {
        // 响应测量只覆盖参数段（preamp + 双二阶）—— 配了 IR 也不该改变 `response_db`。
        // 这是刻意的分工：任意 IR 没有解析参照物，±0.1dB 判据不把它算进来。
        let p = write_ir("narrow", &[1.0, 0.0, 0.0, 0.0], FS, 1);
        let c = cfg_with_ir(&p);
        let chain = Chain::build(&c, FS as f64).unwrap();
        assert!(chain.ir().is_some(), "IR 应已读进链里");
        assert!(chain.response_db(1000.0, FS as f64).abs() < 1e-12);
        let _ = std::fs::remove_file(&p);
    }

    // ── 条件段 If / Else（2026-10-03）────────────────────────────────

    /// 左右喂**同一个** 1kHz 正弦的立体声素材。
    fn identical_stereo(frames: usize) -> Audio {
        let one = tone(FS, 1, 1000.0, frames, 0.5);
        let mut stereo = one.clone();
        stereo.channels = 2;
        stereo.samples.clear();
        for v in &one.samples {
            stereo.samples.push(*v);
            stereo.samples.push(*v);
        }
        stereo
    }

    const PEAK_9DB: &str =
        r#"{ "kind": "peaking", "freq_hz": 1000, "gain_db": 9, "q": 3 }"#;

    #[test]
    fn if_else_applies_filters_only_to_the_named_channel() {
        // 只给声道 0 挂 +9dB 的 peaking ⇒ 左声道与「单独渲染同一条链」**逐位一致**，
        // 右声道**原样不动**（`then` 命中 0、其余声道两串都空）。
        let stereo = identical_stereo(4000);
        let one = tone(FS, 1, 1000.0, 4000, 0.5);
        let c = cfg(&format!(
            r#"{{ "if_else": [ {{ "channel": 0, "then": [ {PEAK_9DB} ] }} ] }}"#
        ));
        let out = render(&stereo, &c).unwrap();
        let left = render(&one, &cfg(&format!(r#"{{ "filters": [ {PEAK_9DB} ] }}"#))).unwrap();

        assert_eq!(out.samples.len(), stereo.samples.len());
        for i in 0..one.samples.len() {
            assert_eq!(out.samples[2 * i], left.samples[i], "左声道第 {i} 个样本");
            assert_eq!(out.samples[2 * i + 1], one.samples[i], "右声道第 {i} 个样本应原样");
        }
    }

    #[test]
    fn if_else_else_branch_covers_the_other_channels() {
        // 声道 0 的 `then` 为空 ⇒ 只有「不命中」的声道走 `else` 的 +9dB。
        // 左声道原样、右声道被抬高 —— 这正是 If/Else 的「否则」分支。
        let stereo = identical_stereo(4000);
        let one = tone(FS, 1, 1000.0, 4000, 0.5);
        let c = cfg(&format!(
            r#"{{ "if_else": [ {{ "channel": 0, "then": [], "else": [ {PEAK_9DB} ] }} ] }}"#
        ));
        let out = render(&stereo, &c).unwrap();
        let right = render(&one, &cfg(&format!(r#"{{ "filters": [ {PEAK_9DB} ] }}"#))).unwrap();

        for i in 0..one.samples.len() {
            assert_eq!(out.samples[2 * i], one.samples[i], "左声道第 {i} 个样本应原样");
            assert_eq!(out.samples[2 * i + 1], right.samples[i], "右声道第 {i} 个样本");
        }
    }

    #[test]
    fn per_channel_response_adds_the_branch_that_channel_takes() {
        // 面板的「通道槽」画曲线用的就是这条：全局链 **加上** 本声道命中的那一支。
        // 判据：与「把那一支直接拼进全局 filters」的另一条链逐点比 —— 频响相乘 ⇔ dB 相加，
        // 所以两者必须逐位相等（拿 ±0.1dB 那种实测口径反而松了）。
        let c = cfg(&format!(
            r#"{{ "preamp_db": -2.0,
                 "filters": [ {{ "kind": "peaking", "freq_hz": 500, "gain_db": 3, "q": 1.0 }} ],
                 "if_else": [ {{ "channel": 0, "then": [ {PEAK_9DB} ],
                                 "else": [ {{ "kind": "low_shelf", "freq_hz": 120, "gain_db": 6 }} ] }} ] }}"#
        ));
        let chain = Chain::build(&c, FS as f64).unwrap();
        let hit = Chain::build(
            &cfg(&format!(
                r#"{{ "preamp_db": -2.0,
                     "filters": [ {{ "kind": "peaking", "freq_hz": 500, "gain_db": 3, "q": 1.0 }}, {PEAK_9DB} ] }}"#
            )),
            FS as f64,
        )
        .unwrap();
        let miss = Chain::build(
            &cfg(
                r#"{ "preamp_db": -2.0,
                     "filters": [ { "kind": "peaking", "freq_hz": 500, "gain_db": 3, "q": 1.0 },
                                  { "kind": "low_shelf", "freq_hz": 120, "gain_db": 6 } ] }"#,
            ),
            FS as f64,
        )
        .unwrap();

        for f in [20.0, 120.0, 500.0, 1000.0, 5000.0, 20000.0] {
            let a = chain.response_db_for_channel(f, FS as f64, 0);
            let want = hit.response_db(f, FS as f64);
            assert!((a - want).abs() < 1e-12, "命中声道 @{f}Hz：{a} vs {want}");
            let b = chain.response_db_for_channel(f, FS as f64, 1);
            let want = miss.response_db(f, FS as f64);
            assert!((b - want).abs() < 1e-12, "未命中声道 @{f}Hz：{b} vs {want}");
        }
        // 没有条件段时逐点等于全局响应 —— 面板切回「全局」槽画的就是这条。
        let plain = Chain::build(&cfg(r#"{ "preamp_db": -2.0 }"#), FS as f64).unwrap();
        for f in [20.0, 500.0, 20000.0] {
            assert!(
                (plain.response_db_for_channel(f, FS as f64, 0) - plain.response_db(f, FS as f64))
                    .abs()
                    < 1e-12
            );
        }
    }

    #[test]
    fn reset_clears_the_delay_line_and_filter_states() {
        // 先喂一段别的音频把延迟线与滤波器状态「用热」，再 `reset()` —— 之后必须与
        // **全新实例**逐位一致（宿主 seek 后靠的就是这条：状态属于上一段音频）。
        let c = cfg(
            r#"{ "delay_ms": 1.0,
                 "filters": [ { "kind": "peaking", "freq_hz": 1000, "gain_db": 6, "q": 2 } ] }"#,
        );
        let chain = Chain::build(&c, FS as f64).unwrap();
        let probe = tone(FS, 1, 997.0, 480, 0.5);

        let mut used = ChainRuntime::new(&chain, 1).unwrap();
        let mut warm = tone(FS, 1, 1000.0, 96, 0.6);
        used.process_interleaved(&mut warm.samples).unwrap();
        used.reset();

        let mut fresh = ChainRuntime::new(&chain, 1).unwrap();
        let mut a = probe.samples.clone();
        let mut b = probe.samples.clone();
        used.process_interleaved(&mut a).unwrap();
        fresh.process_interleaved(&mut b).unwrap();
        assert_eq!(a, b, "reset 之后必须与全新实例逐位一致");
    }

    #[test]
    fn if_else_rejects_a_condition_channel_that_does_not_exist() {
        // 声道 5 在 2 声道流上**永远不命中** = 一个静默失效的配置 ⇒ 必须在 `new` 里挡住。
        let chain = Chain::build(
            &cfg(&format!(
                r#"{{ "if_else": [ {{ "channel": 5, "then": [ {PEAK_9DB} ] }} ] }}"#
            )),
            FS as f64,
        )
        .unwrap();
        let e = ChainRuntime::new(&chain, 2).unwrap_err();
        assert!(e.contains("越界"), "{e}");
    }

    // ── Phase 2：平衡 / 单边延迟 / 交叉馈送 / 宽度 / 限幅器 / 电平表（Batch 1B）──
    /// 立体声：左 = `l`、右 = `r`（逐帧交错）。
    fn stereo_frames(l: &[f64], r: &[f64]) -> Audio {
        assert_eq!(l.len(), r.len());
        let mut samples = Vec::with_capacity(l.len() * 2);
        for i in 0..l.len() {
            samples.push(l[i]);
            samples.push(r[i]);
        }
        Audio {
            sample_rate: FS,
            channels: 2,
            format: SampleFormat::Pcm16,
            samples,
        }
    }

    /// 直接驱动 `ChainRuntime`（**不**经 `render`）：电平表与限幅器状态都在 runtime 上。
    fn run_frames(c: &ChainConfig, channels: usize, block: &mut [f64]) -> ChainRuntime {
        let chain = Chain::build(c, FS as f64).unwrap();
        let mut rt = ChainRuntime::new(&chain, channels).unwrap();
        rt.process_interleaved(block).unwrap();
        rt
    }

    fn two_tones(frames: usize, amp: f64) -> Audio {
        let l = tone(FS, 1, 1000.0, frames, amp);
        let r = tone(FS, 1, 3000.0, frames, amp);
        stereo_frames(&l.samples, &r.samples)
    }

    #[test]
    fn release_coeff_and_peak_decay_have_the_documented_shape() {
        // 一阶接近系数：τ·fs = 1 时正好是 1 - e^-1。
        let a = release_coeff(1.0, 1.0);
        assert!((a - (1.0 - (-1.0f64).exp())).abs() < 1e-15, "{a}");
        // 峰值包络的乘数则是 e^-1（300ms 掉一个 e），两者不是同一个数。
        let d = peak_decay(FS as f64);
        assert!(d < 1.0 && d > 0.9999, "48k 下 300ms 的衰减乘数是 {d}");
        let mut p = 1.0f64;
        for _ in 0..(0.3 * FS as f64) as usize {
            p *= d;
        }
        assert!((p - (-1.0f64).exp()).abs() < 1e-9, "300ms 之后包络是 {p}");
    }

    #[test]
    fn neutral_phase2_is_a_bit_exact_passthrough_with_all_new_stages_present() {
        // 老配置不带这些字段 ⇒ 全部中性 ⇒ 逐位直通（阶段 5-9 全部被跳过）。
        let a = two_tones(2048, 0.7);
        let c = cfg("{}");
        assert!(c.crossfeed_mode == CrossfeedMode::Off && !c.auto_preamp);
        let out = render(&a, &c).unwrap();
        assert_eq!(out.samples, a.samples);

        // 中性的 p2 也必须认：宽度 1.0 / 增益 1.0 / 交叉馈送 0。
        let p2 = Phase2Params::neutral(FS as f64);
        assert_eq!(p2.left_gain, 1.0);
        assert_eq!(p2.right_gain, 1.0);
        assert_eq!(p2.stereo_width, 1.0);
        assert_eq!(p2.crossfeed_k, 0.0);
        assert!((p2.peak_decay - peak_decay(FS as f64)).abs() < 1e-15);
    }

    #[test]
    fn balance_scales_the_far_side_and_damping_scales_its_own_side() {
        // balance = +0.25 ⇒ 左 ×0.75、右 ×1.0；右声道 −6dB 再乘一次（互相独立）。
        let frames = 256;
        let mut block = vec![0.5; frames * 2];
        let rt = run_frames(
            &cfg(r#"{ "balance": 0.25, "right_damping_db": -6.0 }"#),
            2,
            &mut block,
        );
        let want_l = 0.5 * 0.75;
        let want_r = 0.5 * db_to_linear(-6.0);
        for i in 0..frames {
            assert!((block[2 * i] - want_l).abs() < 1e-12, "左 {} vs {want_l}", block[2 * i]);
            assert!(
                (block[2 * i + 1] - want_r).abs() < 1e-12,
                "右 {} vs {want_r}",
                block[2 * i + 1]
            );
        }
        // 表头看到的是**送出链之后**的电平。
        let m = rt.meter_snapshot();
        assert!((m.peak_l - want_l).abs() < 1e-12, "{}", m.peak_l);
        assert!((m.peak_r - want_r).abs() < 1e-12, "{}", m.peak_r);

        // balance = -1 ⇒ 全左：右声道被完全压掉。
        let mut block = vec![0.5; 64];
        run_frames(&cfg(r#"{ "balance": -1.0 }"#), 2, &mut block);
        for v in block.chunks(2) {
            assert!((v[0] - 0.5).abs() < 1e-12, "左声道不该被平衡压");
            assert!(v[1].abs() < 1e-15, "右声道应被压到 0");
        }
    }

    #[test]
    fn fractional_microsecond_delay_lands_between_two_samples() {
        // 100us @48k = 4.8 个样本：冲击落在 4.8 处 ⇒ 左声道原样、右声道是插值。
        let c = cfg(r#"{ "left_delay_us": 0.0, "right_delay_us": 100.0 }"#);
        let frames = 64;
        let mut l = vec![0.0; frames];
        let mut r = vec![0.0; frames];
        l[0] = 1.0;
        r[0] = 1.0;
        let a = stereo_frames(&l, &r);
        let out = render(&a, &c).unwrap();

        let d = 100.0e-6 * FS as f64;
        assert!((d - 4.8).abs() < 1e-12);
        assert!((out.samples[0] - 1.0).abs() < 1e-15, "左声道不该被延迟");
        // 右声道插值：第 4 格得到 1 - frac、第 5 格得到 frac，其余为 0。
        let frac = d - d.floor();
        let mut expect = vec![0.0; frames];
        expect[4] = 1.0 - frac;
        expect[5] = frac;
        for i in 0..frames {
            assert!(
                (out.samples[2 * i + 1] - expect[i]).abs() < 1e-12,
                "右声道第 {i} 格：{} vs {}",
                out.samples[2 * i + 1],
                expect[i]
            );
        }
        // 插值后总和仍为 1（线性插值不丢能量）。
        let sum: f64 = (0..frames).map(|i| out.samples[2 * i + 1]).sum();
        assert!((sum - 1.0).abs() < 1e-12, "插值后总和应是 1：{sum}");

        // 同一条配置在 44.1k 上换算的是另一串样本数（配置里没有采样率）。
        let c2 = Chain::build(&cfg(r#"{ "right_delay_us": 100.0 }"#), 44100.0).unwrap();
        assert!((c2.p2.right_delay_samples - 4.41).abs() < 1e-12);
        assert_eq!(c2.p2.left_delay_samples, 0.0);
        assert_eq!(c2.p2.left_gain, 1.0);
    }

    #[test]
    fn chu_moy_and_jan_meier_bleed_into_the_opposite_channel() {
        let frames = 8192;
        for mode in ["chu_moy", "jan_meier"] {
            let json = format!(r#"{{ "crossfeed_mode": "{mode}", "crossfeed_strength": 1.0 }}"#);
            let c = cfg(&json);
            let k = if mode == "chu_moy" { 0.35 } else { 0.45 };
            assert_eq!(
                c.crossfeed_mode,
                if mode == "chu_moy" {
                    CrossfeedMode::ChuMoy
                } else {
                    CrossfeedMode::JanMeier
                }
            );

            // 只有左声道有信号 ⇒ 右声道必须收到（馈送），但弱于本侧。
            let l = tone(FS, 1, 1000.0, frames, 0.5);
            let r = vec![0.0; frames];
            let a = stereo_frames(&l.samples, &r);
            let out = render(&a, &c).unwrap();
            let tail = frames / 2;
            let peak_l = (tail..frames).fold(0.0f64, |m, i| m.max(out.samples[2 * i].abs()));
            let peak_r = (tail..frames).fold(0.0f64, |m, i| m.max(out.samples[2 * i + 1].abs()));
            assert!(peak_r > 0.01, "{mode}: 对侧一点都没有（{peak_r}）");
            assert!(peak_r < peak_l, "{mode}: 馈送不该强过本侧（{peak_r} vs {peak_l}）");
            // 混合路径多走了一段延迟（低通 + 分数插值），与直通路径不同相 ⇒
            // 峰值比只作量级判据：在本侧的 k/(1+k) 附近，且绝不到本侧的量级。
            let expect = k / (1.0 + k);
            let ratio = peak_r / peak_l;
            assert!(
                ratio > expect * 0.5 && ratio < 1.0,
                "{mode}: 馈送比 {ratio} 应在 ({:.3}, 1.0) 之间",
                expect * 0.5
            );

            // 强度 0 ⇒ 一点都不馈送（判据不是形同虚设的另一半）
            let off = cfg(&format!(
                r#"{{ "crossfeed_mode": "{mode}", "crossfeed_strength": 0.0 }}"#
            ));
            let silent = render(&a, &off).unwrap();
            assert!(
                silent.samples.chunks(2).all(|f| f[1].abs() < 1e-15),
                "{mode}: 强度 0 时右声道应仍为 0"
            );
        }
    }

    #[test]
    fn crossfeed_low_pass_rejects_high_frequencies() {
        // 同样的馈送，1kHz 与 10kHz 的泄漏量差很多 ⇒ 对侧拿到的那条确实被低通了。
        let frames = 8192;
        let leak = |freq: f64, mode: &str| -> f64 {
            let json = format!(r#"{{ "crossfeed_mode": "{mode}", "crossfeed_strength": 1.0 }}"#);
            let l = tone(FS, 1, freq, frames, 0.5);
            let r = vec![0.0; frames];
            let a = stereo_frames(&l.samples, &r);
            let out = render(&a, &cfg(&json)).unwrap();
            let mut acc = 0.0f64;
            for i in frames / 2..frames {
                acc += out.samples[2 * i + 1] * out.samples[2 * i + 1];
            }
            (acc / (frames / 2) as f64).sqrt()
        };
        for mode in ["chu_moy", "jan_meier"] {
            let lo = leak(1000.0, mode);
            let hi = leak(10000.0, mode);
            assert!(
                hi < lo * 0.5,
                "{mode}: 10kHz 的泄漏 {hi} 应明显低于 1kHz 的 {lo}（低通没生效？）"
            );
        }
    }

    #[test]
    fn crossfeed_of_a_mono_signal_stays_within_unity() {
        // 单声道（L == R 的立体声素材）：增益 = (1 + k)/(1 + k) = 1 ⇒ 不抬电平。
        let frames = 4096;
        let dc = vec![0.5; frames];
        for mode in ["chu_moy", "jan_meier"] {
            let json = format!(r#"{{ "crossfeed_mode": "{mode}", "crossfeed_strength": 1.0 }}"#);
            let a = stereo_frames(&dc, &dc);
            let out = render(&a, &cfg(&json)).unwrap();
            for (i, v) in out.samples.iter().enumerate() {
                assert!(v.abs() <= 1.0, "{mode}: 第 {i} 个样本 {v} 越过了满量程");
            }
            // 稳态（后半段）回到 0.5 附近 —— 一阶低通的直流增益是 1。
            let tail = &out.samples[frames..];
            let peak = tail.iter().fold(0.0f64, |m, v| m.max(v.abs()));
            assert!(
                (peak - 0.5).abs() < 0.02,
                "{mode}: 单声道稳态电平 {peak} 应接近 0.5"
            );
        }
    }

    #[test]
    fn stereo_width_zero_collapses_to_mono_one_is_passthrough_two_widens() {
        let frames = 512;
        let l = tone(FS, 1, 500.0, frames, 0.4);
        let r = tone(FS, 1, 3000.0, frames, 0.4);
        let a = stereo_frames(&l.samples, &r.samples);

        // 1.0 = 逐位直通
        let one = render(&a, &cfg(r#"{ "stereo_width": 1.0 }"#)).unwrap();
        assert_eq!(one.samples, a.samples);

        // 0.0 = 单声道：左右逐位相同，且等于两者的中值
        let zero = render(&a, &cfg(r#"{ "stereo_width": 0.0 }"#)).unwrap();
        for i in 0..frames {
            let m = 0.5 * (a.samples[2 * i] + a.samples[2 * i + 1]);
            assert!((zero.samples[2 * i] - m).abs() < 1e-15, "第 {i} 帧左");
            assert!((zero.samples[2 * i + 1] - m).abs() < 1e-15, "第 {i} 帧右");
            assert_eq!(zero.samples[2 * i], zero.samples[2 * i + 1]);
        }

        // 2.0 = 侧信号翻倍：差分恰好是原来的两倍，中值不变
        let two = render(&a, &cfg(r#"{ "stereo_width": 2.0 }"#)).unwrap();
        for i in 0..frames {
            let d0 = a.samples[2 * i] - a.samples[2 * i + 1];
            let d2 = two.samples[2 * i] - two.samples[2 * i + 1];
            assert!((d2 - 2.0 * d0).abs() < 1e-12, "第 {i} 帧差分 {d2} vs {}", 2.0 * d0);
            let m0 = 0.5 * (a.samples[2 * i] + a.samples[2 * i + 1]);
            let m2 = 0.5 * (two.samples[2 * i] + two.samples[2 * i + 1]);
            assert!((m2 - m0).abs() < 1e-12, "第 {i} 帧中值应不变");
        }
        // 2.0 确实更宽：侧信号能量是 1.0 的 4 倍
        let side = |x: &Audio| -> f64 {
            x.samples
                .chunks(2)
                .map(|f| ((f[0] - f[1]) / 2.0).powi(2))
                .sum::<f64>()
        };
        let ratio = side(&two) / side(&a);
        assert!((ratio - 4.0).abs() < 1e-9, "侧信号能量比 {ratio} 应为 4");
    }

    #[test]
    fn auto_preamp_limiter_hits_the_ceiling_and_reports_its_reduction() {
        // +6dB 的 preamp 把 0.8 抬到 ~1.6 ⇒ 自动预增益必须把它压回 <= 0.966。
        let c = cfg(r#"{ "preamp_db": 6.0, "auto_preamp": true }"#);
        let a = two_tones(4800, 0.8);
        let chain = Chain::build(&c, FS as f64).unwrap();
        let mut rt = ChainRuntime::new(&chain, 2).unwrap();
        let mut block = a.samples.clone();
        rt.process_interleaved(&mut block).unwrap();

        let peak = block.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        assert!(peak <= LIMITER_CEILING + 1e-12, "峰值 {peak} 越过了上限");
        assert!(peak > LIMITER_CEILING * 0.8, "压得过头了：{peak}");
        // 衰减量：20·log10(0.966/1.6) ≈ −4.4dB
        let m = rt.meter_snapshot();
        assert!(m.auto_preamp_reduction_db > 0.0, "衰减量应大于 0：{m:?}");
        let want = -20.0 * (LIMITER_CEILING / (0.8 * db_to_linear(6.0))).log10();
        assert!(
            (m.auto_preamp_reduction_db - want).abs() < 0.2,
            "衰减量 {} 应接近 {want}",
            m.auto_preamp_reduction_db
        );
        // 送出链之后不该再越界
        assert_eq!(m.clipped_samples, 0, "限幅后仍有越界样本：{m:?}");

        // 关掉 auto_preamp ⇒ 同一段素材会越界（判据不是形同虚设）
        let loud = render(&a, &cfg(r#"{ "preamp_db": 6.0 }"#)).unwrap();
        assert!(loud.clipped_samples() > 0, "这个用例没造出越界，判据就形同虚设");

        // 不越界时不衰减（逐位不变）
        let quiet = cfg(r#"{ "auto_preamp": true }"#);
        let out = render(&a, &quiet).unwrap();
        assert_eq!(out.samples, a.samples, "未越界时应逐位直通");
    }

    #[test]
    fn meter_snapshot_reports_peaks_rms_and_clipped_samples() {
        // 1200Hz @48k：48000 帧（1 秒 = 10τ），让 100ms 指数 RMS 充分收敛到稳态 A/√2；
        // 48000/(4·1200) = 10 是整数，末波峰后 9 样本峰值包络衰减约 0.06%。
        let frames = 48_000;
        let one = tone(FS, 1, 1200.0, frames, 0.5);
        let inv: Vec<f64> = one.samples.iter().map(|v| -v).collect();
        let a = stereo_frames(&one.samples, &inv);
        let mut rt = run_frames(&cfg("{}"), 2, &mut a.samples.clone());

        let m = rt.meter_snapshot();
        assert!((m.peak_l - 0.5).abs() < 1e-3, "峰值左 {}", m.peak_l);
        assert!((m.peak_r - 0.5).abs() < 1e-3, "峰值右 {}", m.peak_r);
        // 正弦的 RMS = A/√2
        let want = 0.5 / std::f64::consts::SQRT_2;
        assert!((m.rms_l - want).abs() < 5e-3, "RMS 左 {} 应接近 {want}", m.rms_l);
        assert!((m.rms_r - want).abs() < 5e-3, "RMS 右 {} 应接近 {want}", m.rms_r);
        assert!(
            (m.peak_db_l - 20.0 * 0.5f64.log10()).abs() < 0.02,
            "峰值 dB 左 {}",
            m.peak_db_l
        );
        assert_eq!(m.clipped_samples, 0);

        // 越界样本要被数出来（|s| > 1.0，**送出链之后**）
        let loud = two_tones(1024, 1.5);
        let mut block = loud.samples.clone();
        let rt2 = run_frames(&cfg("{}"), 2, &mut block);
        let m2 = rt2.meter_snapshot();
        let n = block.iter().filter(|v| v.abs() > 1.0).count() as u64;
        assert!(n > 0, "这个用例没造出越界");
        assert_eq!(m2.clipped_samples, n, "越界样本数应逐个数出来");

        // 全零 ⇒ -120.0 dB（不是 -inf）
        let mut silent = vec![0.0; 256];
        let rt3 = run_frames(&cfg("{}"), 2, &mut silent);
        let m3 = rt3.meter_snapshot();
        assert_eq!(m3.peak_db_l, -120.0);
        assert_eq!(m3.rms_db_r, -120.0);
        assert_eq!(m3.peak_l, 0.0);

        // reset_meter 只清表，不清音频状态
        rt.reset_meter();
        let m4 = rt.meter_snapshot();
        assert_eq!(m4.peak_l, 0.0);
        assert_eq!(m4.rms_l, 0.0);
        assert_eq!(m4.clipped_samples, 0);
        assert_eq!(m4.auto_preamp_reduction_db, 0.0);
        assert_eq!(m4.peak_db_l, -120.0);
    }

    #[test]
    fn reset_clears_every_phase2_state_too() {
        // 把所有新状态都用热（单边延迟、交叉馈送、宽度、限幅器、表头），再 reset ⇒
        // 必须与全新实例逐位一致。
        let c = cfg(
            r#"{ "left_delay_us": 40.0, "right_delay_us": 13.0,
                 "crossfeed_mode": "jan_meier", "crossfeed_strength": 0.8,
                 "stereo_width": 1.3, "preamp_db": 6.0, "auto_preamp": true }"#,
        );
        let chain = Chain::build(&c, FS as f64).unwrap();
        let probe = two_tones(512, 0.5);

        let mut used = ChainRuntime::new(&chain, 2).unwrap();
        let mut warm = two_tones(256, 1.2);
        used.process_interleaved(&mut warm.samples).unwrap();
        assert!(
            used.meter_snapshot().auto_preamp_reduction_db > 0.0,
            "没压过就测不出 reset"
        );
        used.reset();

        let after = used.meter_snapshot();
        assert_eq!(after.clipped_samples, 0);
        assert_eq!(after.peak_l, 0.0);
        assert_eq!(after.auto_preamp_reduction_db, 0.0);

        let mut fresh = ChainRuntime::new(&chain, 2).unwrap();
        let mut a = probe.samples.clone();
        let mut b = probe.samples.clone();
        used.process_interleaved(&mut a).unwrap();
        fresh.process_interleaved(&mut b).unwrap();
        assert_eq!(a, b, "reset 之后必须与全新实例逐位一致");
        assert_eq!(used.meter_snapshot(), fresh.meter_snapshot());
    }

    // ── 5ms 参数平滑（实时通路，零分配）──────────────────────────────

    #[test]
    fn smoother_with_a_five_millisecond_tau_hits_63_percent_in_5ms() {
        // τ = 5ms @48k ⇒ 240 个样本走到 63.2%。这条钉的是**时间常数**本身，
        // 而不是「有没有斜坡」—— 后者在 τ 写错一个数量级时仍然成立。
        let fs = FS as f64;
        let mut s = Smoother::db(0.0, fs);
        s.set(-12.0);
        let n = (SMOOTHING_TAU_SECS * fs).round() as usize;
        assert_eq!(n, 240);
        for _ in 0..n {
            s.next();
        }
        let want = -12.0 * (1.0 - (-1.0f64).exp());
        assert!(
            (s.current() - want).abs() < 1e-6,
            "5ms 之后是 {}，应为 {want}",
            s.current()
        );
        assert!(!s.is_settled(), "5ms 时还不该到位");

        // 指数斜坡**永远**到不了目标，所以按相对误差 1e-10 钉住：残差 = 12·e^(-k)，
        // 要 k ≈ 25.5τ（约 128ms）才落进 1e-10。这条钉的是「尾巴不会无限长」——
        // 钉住之后再多走样本也只是同一个值。
        for _ in 0..(8 * n) {
            s.next();
        }
        assert!(
            !s.is_settled(),
            "8τ 时残差还有 {:.3e}dB，不该已经钉住",
            s.target() - s.current()
        );
        for _ in 0..(20 * n) {
            s.next();
        }
        assert!(s.is_settled(), "28τ 之后应当钉住，残差 {}", s.target() - s.current());
        assert_eq!(s.current(), -12.0);
        assert_eq!(s.next(), -12.0);

        // `snap` 不走路：初始化 / seek 之后立刻是稳态。
        let mut t = Smoother::linear(1.0, fs);
        t.set(0.0);
        t.snap(0.0);
        assert!(t.is_settled());
        assert_eq!(t.next(), 0.0);
    }

    #[test]
    fn set_preamp_db_ramps_instead_of_stepping() {
        // 直流输入 ⇒ 输出的每一步差异就是**增益本身的台阶**。直接换值会出 0.5→0.25
        // 这样的一步（−6dB 的台阶）；平滑之后最大一步必须远小于它。
        let chain = Chain::build(&cfg("{}"), FS as f64).unwrap();
        let mut rt = ChainRuntime::new(&chain, 2).unwrap();
        let frames = 4800; // 100ms = 20τ
        let mut warm = vec![0.5f64; frames * 2];
        rt.process_interleaved(&mut warm).unwrap();
        assert!(rt.params_settled());

        rt.set_preamp_db(-6.0).unwrap();
        assert!(!rt.params_settled(), "改了参数不该立刻算到位");
        let mut buf = vec![0.5f64; frames * 2];
        rt.process_interleaved(&mut buf).unwrap();

        // 基线取**块内第一帧之前**的稳态值。这里不拿 0.5 当基线：`enable_mix` 在第一次
        // 处理时自己也从「未启用」爬上来，与 preamp 的斜坡叠在一起，第一帧本来就比 0.5
        // 低一点。判据只看**块内相邻两帧**的差 —— 台阶长什么样，这才是它该问的事。
        let mut max_step = 0.0f64;
        let mut prev = buf[0];
        for v in buf.chunks(2).map(|f| f[0]) {
            max_step = max_step.max((v - prev).abs());
            prev = v;
        }
        let full_step = 0.5 - 0.5 * db_to_linear(-6.0);
        assert!(
            max_step < full_step * 0.05,
            "最大一步 {max_step} 相对台阶 {full_step} 太大 —— 没走斜坡？"
        );
        // 斜坡收尾：末尾几帧已经贴住目标增益（0.5 × -6dB = 0.2506）。
        let tail = buf[buf.len() - 2];
        assert!(
            (tail - 0.5 * db_to_linear(-6.0)).abs() < 1e-3,
            "斜坡末尾是 {tail}"
        );
        // 20τ 之后已经落在 1e-9 量级的残差里 —— 还在 1e-10 的钉住半径之外，属正常。
        assert!(
            (rt.preamp_db() - (-6.0)).abs() < 1e-12,
            "目标应当是 −6dB，收到 {}",
            rt.preamp_db()
        );
        assert_eq!(rt.preamp_db(), -6.0);
        assert!(
            (rt.output_gain_db() - -6.0).abs() < 1e-6,
            "出链增益应当贴着 −6dB，收到 {}",
            rt.output_gain_db()
        );
    }

    #[test]
    fn bypass_fade_returns_to_the_dry_signal_without_a_click() {
        // 链里挂 +6dB 的 preamp：旁通该把输出按 5ms 斜坡送回**输入**（而不是直接切）。
        // 用 preamp 而不是 peaking 来抬电平：peaking 对**直流**几乎没有增益（滤波器在
        // DC 上恒为 1），拿它当这条判据的激励只会得到 1.02 倍，判据等于没立。
        let c = cfg(r#"{ "preamp_db": 6.0 }"#);
        let chain = Chain::build(&c, FS as f64).unwrap();
        let mut rt = ChainRuntime::new(&chain, 2).unwrap();
        let dc = vec![0.2f64; 2 * 4800];
        let mut warm = dc.clone();
        rt.process_interleaved(&mut warm).unwrap();
        let wet = warm[0];
        assert!(
            wet - 0.2 > 0.05,
            "这条链没把电平抬起来（{wet}）—— 判据会形同虚设"
        );
        rt.set_enabled(false);
        let mut buf = dc.clone();
        rt.process_interleaved(&mut buf).unwrap();
        let mut max_step = 0.0f64;
        let mut prev = wet;
        for v in buf.chunks(2).map(|f| f[0]) {
            max_step = max_step.max((v - prev).abs());
            prev = v;
        }
        assert!(
            max_step < (wet - 0.2) * 0.05,
            "旁通的最大一步 {max_step} 太大（直接切了？）"
        );
        // 斜坡走完（约 44ms）之后输出必须**回到输入**。断言留 1e-9 的余量而不是逐位相等：
        // 淡化的最后一段是 `0.2 + mix·(wet − 0.2)`，mix 在 1e-10 处才被钉住，块尾还有
        // 一点点浮点尾巴 —— 那是平滑器「到位」判据的粒度，不是输出精度的问题。
        let tail = buf[buf.len() - 2];
        assert!(
            (tail - 0.2).abs() < 1e-9,
            "旁通走完之后应回到输入 0.2，收到 {tail}"
        );
        // 淡化权重已经贴着 0（相对 1e-10 的钉住判据）：`is_settled` 才是「逐位不动」
        // 的那条判据，这里查的是它的**方向** —— 权重确实在往 0 走、并且走到了极小。
        assert!(
            rt.bypass_mix() < 1e-6,
            "淡化权重应已贴近 0，收到 {}",
            rt.bypass_mix()
        );
        assert!(!rt.enabled());
    }

    #[test]
    fn process_frame_stays_bit_exact_once_the_params_are_settled() {
        // 平滑器**不能**给稳态留一个尾巴：全部到位时，空链仍逐位直通。
        let chain = Chain::build(&cfg("{}"), FS as f64).unwrap();
        let mut rt = ChainRuntime::new(&chain, 2).unwrap();
        rt.settle_params();
        let a = two_tones(1024, 0.7);
        let mut buf = a.samples.clone();
        rt.process_interleaved(&mut buf).unwrap();
        assert_eq!(buf, a.samples);
        assert_eq!(rt.smoothing_tau_secs(), SMOOTHING_TAU_SECS);
    }

    // ── 新增 4 枚效果器（限幅 / 等响度 / 电子管染色 / 超低频激励）──────

    #[test]
    fn new_effects_are_bit_exact_passthrough_when_disabled() {
        // 旧配置（不带新字段）⇔ 全部关：即使把参数填满，只要 enabled=false 就必须逐位直通。
        let c = cfg(
            r#"{
                "limiter": { "enabled": false, "ceiling_db": -0.5, "threshold_db": -12, "ratio": 4 },
                "loudness": { "enabled": false, "amount": 1.0 },
                "tube_warmth": { "enabled": false, "drive": 1.0 },
                "sub_bass": { "enabled": false, "amount": 1.0, "cutoff_hz": 85 }
            }"#,
        );
        let a = two_tones(1024, 0.7);
        let mut buf = a.samples.clone();
        run_frames(&c, 2, &mut buf);
        assert_eq!(buf, a.samples);
    }

    #[test]
    fn limiter_keeps_the_peak_below_its_ceiling() {
        let c = cfg(
            r#"{ "limiter": { "enabled": true, "ceiling_db": -0.5, "threshold_db": -12, "ratio": 4 } }"#,
        );
        let a = two_tones(4096, 0.9);
        let out = render(&a, &c).unwrap();
        let peak = out
            .samples
            .iter()
            .fold(0.0_f64, |m, v| m.max(v.abs()));
        let ceiling = 10f64.powf(-0.5 / 20.0);
        assert!(peak <= ceiling + 1e-9, "峰值 {peak} 越过了天花板 {ceiling}");
        assert!(peak < 0.9, "压缩器应真的把峰值压下来");
    }

    #[test]
    fn tube_warmth_and_loudness_and_sub_bass_change_the_sound_stably() {
        // 电子管染色：输出有变化、无直流偏置、峰值有界。
        let tube = cfg(r#"{ "tube_warmth": { "enabled": true, "drive": 0.8 } }"#);
        let tone_1k = tone(FS, 1, 1000.0, 4096, 0.5);
        let warm = render(&tone_1k, &tube).unwrap();
        assert_ne!(warm.samples, tone_1k.samples);
        let dc: f64 = warm.samples.iter().sum::<f64>() / warm.samples.len() as f64;
        assert!(dc.abs() < 1e-3, "不对称削波不能留下直流偏置：{dc}");
        assert!(warm
            .samples
            .iter()
            .all(|v| v.is_finite() && v.abs() <= 1.2));

        // 等响度补偿：低频纯音的 RMS 必须变大（低架式柔和补偿）。
        let loud = cfg(r#"{ "loudness": { "enabled": true, "amount": 1.0 } }"#);
        let low = tone(FS, 1, 100.0, 8192, 0.3);
        let boosted = render(&low, &loud).unwrap();
        let rms = |s: &[f64]| (s.iter().map(|v| v * v).sum::<f64>() / s.len() as f64).sqrt();
        let tail = |s: &[f64]| s[s.len() / 2..].to_vec();
        assert!(
            rms(&tail(&boosted.samples)) > rms(&tail(&low.samples)) * 1.05,
            "等响度补偿应抬高低频能量"
        );

        // 超低频激励：55Hz 输入经过激励后必须出现高通谐波（波形不再只是原正弦）。
        let sub = cfg(
            r#"{ "sub_bass": { "enabled": true, "amount": 1.0, "cutoff_hz": 85 } }"#,
        );
        let deep = tone(FS, 1, 55.0, 8192, 0.5);
        let excited = render(&deep, &sub).unwrap();
        assert!(excited.samples.iter().all(|v| v.is_finite()));
        let diff = excited
            .samples
            .iter()
            .zip(deep.samples.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f64, f64::max);
        assert!(diff > 1e-4, "超低频激励应真的加了新生谐波");
    }

    #[test]
    fn programmatic_out_of_range_effect_params_are_rejected_by_build() {
        let mut bad = ChainConfig::default();
        bad.limiter.enabled = true;
        bad.limiter.ratio = 0.5;
        assert!(Chain::build(&bad, FS as f64).is_err());
        let mut bad = ChainConfig::default();
        bad.sub_bass.enabled = true;
        bad.sub_bass.cutoff_hz = 9_000.0;
        assert!(Chain::build(&bad, FS as f64).is_err());
    }
}
