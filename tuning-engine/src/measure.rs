// ── 频率响应测量（脉冲响应 → FFT → dB）────────────────────────────
//
// S0 的**验收口径**就在这一块：把一条链的增益量出来，跟解析式（`biquad::response_db`）
// 对到 **±0.1dB**。这条口径同时钉住三件事 —— 系数设计、逐样本处理、FFT —— 三者
// 任何一个错位都会让「实测」离开「理论」。
//
// **方法：冲激响应 + FFT**。喂一个单位脉冲进处理器，得到 `h[n]`，它的 DFT **就是**
// 频率响应 `H(e^{jω})`（定义式，没有任何近似）。两条纪律：
//   ① **不加窗**。加窗是「信号不是冲激」时才需要的补丁；这里 h 本身就是冲激响应，
//      加窗等于把 `H` 乘上一个平滑核，反而把要测的东西改掉了。
//   ② **长度要够**。「够」的判据不是拍脑袋定的时长，而是 `tail_db`（见下）——
//      截断没截干净时，测出来的曲线会在低频 / 高 Q 处出现假波纹，而那种波纹看起来
//      很像「滤波器设计有问题」，会把人往错的方向带。

use crate::fft::{fft_in_place, hann_window, next_pow2, spectrum_db};
use serde::{Deserialize, Serialize};

/// 一次测量的结果。
#[derive(Debug, Clone)]
pub struct Response {
    pub sample_rate: f64,
    /// 每个点的频率（Hz），与 `db` 一一对应。
    pub freqs: Vec<f64>,
    /// 每个点的增益（dB，**未做任何归一化** —— 见 `fft::spectrum_db` 的注释）。
    pub db: Vec<f64>,
    /// 缓冲区尾部残余电平（dB，相对脉冲响应的峰值）。
    ///
    /// **这是「本次测量可不可信」的判据**：IIR 的冲激响应是无限长的，截到 `fft_len`
    /// 就必然丢尾巴；`tail_db = -120` 说明丢的东西比峰值低 120dB（可以忽略），
    /// 而 `tail_db = -20` 说明截断噪声会直接盖住曲线的细节（这时该加长缓冲区，
    /// **不是**换个滤波器）。所以它跟着结果一起返回、并进 CLI 的输出。
    pub tail_db: f64,
}

/// 用「喂单位脉冲 → 取前 `fft_len` 个输出 → FFT」量频率响应。
///
/// `process` 是**逐样本的处理器**（一个闭包，内部自己持有状态）—— 单个 `Biquad`、
/// 整条链、将来某个外部效果器都能喂进来，测量这一层不需要知道它们的形态。
/// `fft_len` 必须是 2 的幂（`fft::fft_in_place` 的约束，也是 `next_pow2` 的用途）。
pub fn response_by_impulse<F>(
    mut process: F,
    sample_rate: f64,
    fft_len: usize,
) -> Result<Response, String>
where
    F: FnMut(f64) -> f64,
{
    if !sample_rate.is_finite() || sample_rate <= 0.0 {
        return Err(format!("采样率非法：{sample_rate}"));
    }
    if fft_len == 0 || fft_len & (fft_len - 1) != 0 {
        return Err(format!("测量缓冲区长度必须是 2 的幂（收到 {fft_len}）"));
    }

    // 喂单位脉冲：第 0 个样本给 1，其余给 0。
    let mut re: Vec<f64> = (0..fft_len)
        .map(|n| process(if n == 0 { 1.0 } else { 0.0 }))
        .collect();
    let tail_db = tail_level_db(&re);

    let mut im = vec![0.0f64; fft_len];
    fft_in_place(&mut re, &mut im)?;
    let db = spectrum_db(&re, &im);
    let freqs = (0..db.len())
        .map(|k| k as f64 * sample_rate / fft_len as f64)
        .collect();

    Ok(Response {
        sample_rate,
        freqs,
        db,
        tail_db,
    })
}

/// 冲激响应尾部的残余电平（dB，相对峰值）。见 `Response::tail_db`。
///
/// 取**最后 10%** 的样本看最大值 —— 取最后一个样本会被恰好过零的采样点骗到，
/// 取整段的能量又分不清「衰减慢」与「起点高」。
pub fn tail_level_db(h: &[f64]) -> f64 {
    const FLOOR_DB: f64 = -240.0;
    if h.is_empty() {
        return FLOOR_DB;
    }
    let peak = h.iter().fold(0.0f64, |m, &v| m.max(v.abs()));
    if peak <= 0.0 {
        return FLOOR_DB;
    }
    let start = h.len() - (h.len() / 10).max(1);
    let tail = h[start..].iter().fold(0.0f64, |m, &v| m.max(v.abs()));
    if tail <= 0.0 {
        return FLOOR_DB;
    }
    20.0 * (tail / peak).log10()
}

/// 一段信号里**最强那个分量**的频率与电平。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToneLevel {
    /// 主频（Hz）。**是抛物线插值后的连续值**，不是「落在哪一格」。
    pub freq_hz: f64,
    /// 主频处的电平（dBFS：0dBFS = 满量程正弦，即 `A = 1`）。
    pub db: f64,
    /// 频谱中位数（dBFS）—— 「这段信号是不是一个干净的单音」的粗判据：
    /// 主频离它越远，单音越干净；两者挨得近就说明这是段噪声。
    pub floor_db: f64,
}

/// 零填充倍率。**不是随便定的**（理由见 `tone_level` 里那段）。
const PAD: usize = 8;

/// 最多分析这么多个样本（2^17 = 131072，≈2.7 秒 @48k）。
///
/// 电平测量不需要更长，而**零填充是按倍率放大的**：不做上限，一个十分钟的 WAV
/// 就会要求几百 MB 的 FFT 缓冲区。只取前一段，对「一段稳态的单音」这件事无损。
const MAX_ANALYSIS: usize = 1 << 17;

/// 量一段信号的**主频与电平**（加 Hann 窗 + 8 倍零填充 + 抛物线插值）。
///
/// 两个用处：① S0 的端到端验收 —— `gen` 出来、`render` 过一遍的信号，电平该等于理论值；
/// ② S2 的 loopback —— 那正是「播出一段已知信号、录回来，看它变了多少」，同一个函数。
///
/// **零填充 + 插值不是修饰，是判据的前提**：真实频率很少正好落在格子上，只读峰值格时
/// 扇贝损失最坏会让电平低 1.4dB（Hann 窗），±0.1dB 的判据就整个被盖住了。扇贝损失随
/// 偏移量**平方**衰减，所以 8 倍零填充把最坏情况压到 1/16 格（≈0.02dB），再由对数幅度上
/// 的抛物线顶点补掉最后那一点 —— 这两条都有测试钉着（见本模块末尾那两条）。
///
/// **窗只覆盖真实样本**（长 `l`），补零发生在加窗之后。反过来做（按补零后的长度建窗）
/// 等于把信号拦腰截断，实测会低 3.5dB —— 这个坑踩过。
///
/// 与冲激响应那条（`response_by_impulse`）必须分开：那条量的是**系统**，这条量的是**信号**。
pub fn tone_level(samples: &[f64], sample_rate: f64) -> Result<ToneLevel, String> {
    if !sample_rate.is_finite() || sample_rate <= 0.0 {
        return Err(format!("采样率非法：{sample_rate}"));
    }
    if samples.len() < 64 {
        return Err(format!("至少要 64 个样本才量得出频谱（收到 {}）", samples.len()));
    }
    let x = &samples[..samples.len().min(MAX_ANALYSIS)];
    let l = x.len();

    let w = hann_window(l);
    // 相干增益：加窗会把信号整体压小，电平要按它补回来。**按定义算**（而不是写死 0.5）——
    // 哪天换成别的窗，这里不用改。
    let cg: f64 = w.iter().sum::<f64>() / l as f64;

    let m = next_pow2(l.saturating_mul(PAD));
    let mut re = vec![0.0f64; m];
    for i in 0..l {
        re[i] = x[i] * w[i];
    }
    let mut im = vec![0.0f64; m];
    fft_in_place(&mut re, &mut im)?;
    let db = spectrum_db(&re, &im);

    // 峰值格：跳过 DC（那里是直流分量，不是我们要的音调）。
    // 上限取 `len - 2` 是为了让抛物线插值永远有左右两个邻居。
    let mut k = 1usize;
    for i in 2..db.len() - 1 {
        if db[i] > db[k] {
            k = i;
        }
    }

    // 对数幅度上的抛物线顶点：p 是相对峰值格的偏移（格）
    let (y0, y1, y2) = (db[k - 1], db[k], db[k + 1]);
    let denom = y0 - 2.0 * y1 + y2;
    let p = if denom.abs() > 1e-12 {
        (0.5 * (y0 - y2) / denom).clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let peak_db = y1 - 0.25 * (y0 - y2) * p;
    let freq_hz = (k as f64 + p) * sample_rate / m as f64;

    // 单边幅度：`A = 2·|X| / (l·cg)`（实信号的正频那一半）。这里只把它折成 dB 常数。
    let scale_db = 20.0 * (2.0 / (l as f64 * cg)).log10();

    // 本底：中位数（去掉 DC 与 Nyquist 两格）。用中位数而不是均值 —— 均值会被
    // 主瓣那几格拖高，量出来的「本底」就成了「主瓣的尾巴」。
    let mut half: Vec<f64> = db[1..db.len() - 1].to_vec();
    half.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median_db = half[half.len() / 2];

    Ok(ToneLevel {
        freq_hz,
        db: peak_db + scale_db,
        floor_db: median_db + scale_db,
    })
}

// ── 耳机频响曲线（AutoEQ / Squiglink / REW）───────────────────────────
//
// 这一块的用途只有一个：把「面板上那条预测曲线」算出来 ——
// `DSP 的频响（dB） + 耳机的频响偏差（dB） = 用户实际听到的偏差（dB）`。
//
// 两条纪律：
//   ① **频率轴是对数的**。20Hz→40Hz 与 10kHz→20kHz 在听感上是同一段「一倍频」，
//      在线性频率轴上插值会把低频那一段压成一根竖线、把高频拉得离谱。
//   ② **解析要挡脏文件**。这些 `.txt` 是社区产物：`#` / `*` / `//` 注释、首行表头、
//      逗号或空格、千奇百怪的单位后缀、乱序、重复频率 —— 全部要吃掉，且**不报错**
//      （一份文件里有一行认不出来，不该让整条曲线消失）。

/// 读入一份耳机频响文件（AutoEQ `*.csv` / Squiglink / REW 导出的 `.txt`）。
///
/// 每行两个数：`频率 spl`。分隔符是逗号或任意空白；`#` / `*` / `//` 开头的是注释；
/// 第一列不是数（`frequency`、`Freq (Hz)`、`freq_hz,spl_db` 这类表头）的行整行跳过。
/// 收尾时**按频率排序并合并重复频率**（同一频率取先出现的那一个）。
///
/// 返回可能为空（文件里没有一行是数据）；要不要把空表当错误由调用方定 ——
/// 解析这一层不做政策判断。
pub fn parse_headphone_fr_txt(text: &str) -> Vec<(f32, f32)> {
    let mut out: Vec<(f32, f32)> = Vec::new();
    for raw in text.lines() {
        // BOM 只在文件最开头出现；逐行剔掉比在字节层特殊处理省事，且无害。
        let line = raw.trim().trim_start_matches('\u{feff}').trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#')
            || line.starts_with('*')
            || line.starts_with("//")
            || line.starts_with(';')
        {
            continue;
        }
        // 表头：以字母开头的行（`frequency,spl`、`Freq Hz SPL dB`、`Hz dB`）。
        if line.starts_with(|c: char| c.is_ascii_alphabetic()) {
            continue;
        }
        let mut parts = line
            .split(|c: char| c == ',' || c == ';' || c.is_ascii_whitespace())
            .filter(|s| !s.is_empty());
        let (Some(freq), Some(spl)) = (parts.next(), parts.next()) else {
            continue;
        };
        let (Some(freq), Some(spl)) = (parse_fr_number(freq), parse_fr_number(spl)) else {
            continue;
        };
        // 非法行整行丢掉：0 / 负频率在对数轴上没有位置，NaN 会污染后面每一次插值。
        if !freq.is_finite() || freq <= 0.0 || !spl.is_finite() {
            continue;
        }
        out.push((freq, spl));
    }
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

/// 读一个数，容忍这些社区产物里常见的尾巴：`1k` / `1000Hz` / `"` 引号 / 科学计数法。
/// 数后面的单位记为乘数（`k` = 千），前面的数字照常解析。
fn parse_fr_number(s: &str) -> Option<f32> {
    let s = s.trim().trim_matches('"').trim_matches('\'');
    if s.is_empty() {
        return None;
    }
    if let Ok(v) = s.parse::<f32>() {
        return if v.is_finite() { Some(v) } else { None };
    }
    let end = s
        .find(|c: char| {
            !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == 'e' || c == 'E')
        })
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(end);
    let v: f32 = num.parse().ok()?;
    if !v.is_finite() {
        return None;
    }
    let unit = unit.trim().to_ascii_lowercase();
    let scale = if unit.starts_with('k') { 1000.0 } else { 1.0 };
    Some(v * scale)
}

/// 在一条（已按频率排序的）曲线上取某频点的值，**对数频率线性插值**。
///
/// 两端之外**夹住**（clamp）而不是外推：10Hz 上的值拿去外推到 1Hz 会编出一个测量里
/// 根本没有的数，而低频外推最容易画出「看上去很吓人」的曲线。
/// 空曲线给 0.0dB（= 不改变任何东西，也是「没有曲线」的中性答案）。
pub fn interpolate_fr_db(points: &[(f32, f32)], freq_hz: f32) -> f32 {
    if points.is_empty() || !freq_hz.is_finite() || freq_hz <= 0.0 {
        return 0.0;
    }
    if points.len() == 1 {
        return points[0].1;
    }
    let first = points[0];
    let last = points[points.len() - 1];
    if freq_hz <= first.0 {
        return first.1;
    }
    if freq_hz >= last.0 {
        return last.1;
    }
    // 二分找右端点（曲线可能上百个点、面板每个像素取一次 ⇒ 不做线性扫描）。
    let mut lo = 0usize;
    let mut hi = points.len() - 1;
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if points[mid].0 <= freq_hz {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let (f0, d0) = points[lo];
    let (f1, d1) = points[hi];
    if f1 <= f0 || f0 <= 0.0 || f1 <= 0.0 {
        return d0;
    }
    let t = (freq_hz / f0).ln() / (f1 / f0).ln();
    d0 + (d1 - d0) * t
}

/// 预测曲线的**一个点**：DSP 做了什么、耳机自己偏了多少、合起来用户听到多少。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PredictedCurvePoint {
    pub freq_hz: f32,
    /// DSP 链在这个频点的增益（dB，相对 0dB 基线）。
    pub dsp_db: f32,
    /// 耳机在这个频点的偏差（dB，相对目标曲线）。
    pub headphone_db: f32,
    /// 两者之和 —— 用户实际听到的偏差。
    pub combined_db: f32,
}

/// 把 DSP 曲线与耳机频响**叠在同一个频率轴上**（频率轴由 DSP 曲线定）。
///
/// 为什么以 DSP 曲线为准：面板画的是「我这条 EQ 干了什么」，它的采样点密度是按画布
/// 定的；耳机曲线是参照物，按需插值即可。空耳机曲线 ⇒ `headphone_db == 0`，
/// 预测曲线与 DSP 曲线**逐点相同**（这正是「没加载曲线」该有的样子）。
pub fn compute_predicted_curve(
    dsp_curve: &[(f32, f32)],
    headphone_fr: &[(f32, f32)],
) -> Vec<PredictedCurvePoint> {
    let mut out = Vec::with_capacity(dsp_curve.len());
    for &(freq, dsp_db) in dsp_curve {
        if !freq.is_finite() || freq <= 0.0 {
            continue;
        }
        let dsp_db = if dsp_db.is_finite() { dsp_db } else { 0.0 };
        let headphone_db = interpolate_fr_db(headphone_fr, freq);
        out.push(PredictedCurvePoint {
            freq_hz: freq,
            dsp_db,
            headphone_db,
            combined_db: dsp_db + headphone_db,
        });
    }
    out
}

// ── Post-DSP / Pre-DAC 探针 ────────────────────────────────────────
//
// 「送出 DSP、还没交给声卡」那一刻的电平。为什么在这一处：
//   · DSP **之前**（pre）看到的是素材本身的电平 —— 与增益设置无关；
//   · DSP **之后**（post）看到的才是 DAC 会拿到的数 —— 越界、余量、限幅器在做什么
//     全在这里。宿主只能在这一处插探针（本引擎不碰设备）。
//
// **零分配**：累加器只有几个 `f64` 与两个计数，`push` 只读参数；`snapshot()` 返回 `Copy`
// 的小结构体。整条通路没有一个 `Vec`，可以挂在实时回调里。

/// dB 地板（与 `chain::amp_to_db` 同一个口径：−120dB 代表「静音」，不是 `-inf`）。
const AMP_DB_FLOOR: f32 = -120.0;

/// 一块音频的探针结果（Post-DSP / Pre-DAC 电平快照）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ProbeSnapshot {
    /// DSP 之前那段输入块的 RMS（dBFS）。
    pub pre_rms_db: f32,
    /// 送出 DSP 之后那段输出块的 RMS（dBFS）。
    pub post_rms_db: f32,
    /// 送出 DSP 之后的**峰值**（dBFS）。
    pub post_peak_db: f32,
    /// 峰值离开满量程还剩多少（dB，`0dBFS − 峰值`；负数表示已经越界）。
    /// 这就是「preamp 该减多少」的那个数。
    pub headroom_db: f32,
    /// 这一段里限幅器**实际压下去的量**（dB，>= 0）。它不是「限幅器开了」，
    /// 而是「这一段被它救了多少」。
    pub limiter_gr_db: f32,
    /// 这一段里有没有样本越过满量程（`|s| > 1.0`）—— 与 `headroom_db < 0` 同源，
    /// 但它是逐样本判出来的，不受 dB 舍入影响。
    pub clipped: bool,
}

impl ProbeSnapshot {
    /// 「什么都没有」的读表：全零输入 / 全零输出 ⇒ 两个 RMS 与峰值都在 −120dB 地板，
    /// 余量 +120dB，没有限幅、没有越界。取地板而不是 `NEG_INFINITY` 的理由与
    /// `amp_to_db` 同一条：`-inf` 进了 JSON 就是 `null`，画表会断。
    pub fn silent() -> ProbeSnapshot {
        ProbeSnapshot {
            pre_rms_db: AMP_DB_FLOOR,
            post_rms_db: AMP_DB_FLOOR,
            post_peak_db: AMP_DB_FLOOR,
            headroom_db: -AMP_DB_FLOOR,
            limiter_gr_db: 0.0,
            clipped: false,
        }
    }
}

/// 一块音频的探针**累加器**：喂同一段时间轴上的 pre / post 样本，出一份 `ProbeSnapshot`。
///
/// 只累加平方和与峰值（每对样本两次乘加），`snapshot()` 在块尾算一次 `log10` ——
/// 逐样本调 `log10` 比逐样本乘加贵两个数量级，而电平表不需要那么细的粒度。
#[derive(Debug, Clone, Copy, Default)]
pub struct PostDspProbe {
    pre_sq: f64,
    post_sq: f64,
    post_peak: f64,
    pre_n: u64,
    post_n: u64,
    clipped: bool,
    gr_sum_db: f64,
    gr_n: u64,
}

impl PostDspProbe {
    pub fn new() -> PostDspProbe {
        PostDspProbe::default()
    }

    /// 累加一对**同一时刻**的样本：DSP 之前的 `pre`、DSP 之后的 `post`。
    ///
    /// `limiter_gr_db` 给这一段里限幅器当前的衰减量（不压就传 0.0）—— 于是
    /// `snapshot()` 里的增益衰减是**按样本数加权**的均值，而不是「最后一个样本的值」。
    #[inline]
    pub fn push(&mut self, pre: f64, post: f64, limiter_gr_db: f64) {
        if pre.is_finite() {
            self.pre_sq += pre * pre;
            self.pre_n += 1;
        }
        if post.is_finite() {
            let v = post.abs();
            self.post_sq += post * post;
            if v > self.post_peak {
                self.post_peak = v;
            }
            if v > 1.0 {
                self.clipped = true;
            }
            self.post_n += 1;
        }
        if limiter_gr_db.is_finite() && limiter_gr_db > 0.0 {
            self.gr_sum_db += limiter_gr_db;
            self.gr_n += 1;
        }
    }

    /// 整块累加（交错样本，pre / post 长度必须相同，多的那一边被忽略）。
    ///
    /// `limiter_gr_db` 是**整块共用**的一个值（限幅器的状态按块读）；要逐样本的
    /// 衰减量请用 `push`。
    pub fn push_block(&mut self, pre: &[f64], post: &[f64], limiter_gr_db: f64) {
        let n = pre.len().min(post.len());
        for i in 0..n {
            self.push(pre[i], post[i], limiter_gr_db);
        }
    }

    /// 已经累加了多少个 post 样本。
    pub fn samples(&self) -> u64 {
        self.post_n
    }

    /// 清回初始（下一块重新开始）。
    pub fn clear(&mut self) {
        *self = PostDspProbe::default();
    }

    /// 出这份快照。**不清零** —— 「读表」与「开始下一块」是两件事（`clear` 才是后者）。
    pub fn snapshot(&self) -> ProbeSnapshot {
        let pre_rms = rms_of(self.pre_sq, self.pre_n);
        let post_rms = rms_of(self.post_sq, self.post_n);
        ProbeSnapshot {
            pre_rms_db: amp_to_db_f32(pre_rms),
            post_rms_db: amp_to_db_f32(post_rms),
            post_peak_db: amp_to_db_f32(self.post_peak),
            // 没有信号 ⇒ 余量按最大值给（+120dB）：没有「离满量程最近的样本」，
            // 就不该显示「−120dB 余量」那种读反了的数。
            headroom_db: -amp_to_db_f32(self.post_peak),
            limiter_gr_db: if self.gr_n == 0 {
                0.0
            } else {
                (self.gr_sum_db / self.gr_n as f64) as f32
            },
            clipped: self.clipped,
        }
    }
}

/// 平方和 / 样本数 → 幅度（`n == 0` ⇒ 0，不产生 `NaN`）。
#[inline]
fn rms_of(sq: f64, n: u64) -> f64 {
    if n == 0 || !sq.is_finite() || sq <= 0.0 {
        0.0
    } else {
        (sq / n as f64).sqrt()
    }
}

/// 线性幅度 → dBFS，地板 −120dB（与 `chain::amp_to_db` 同一口径，只是出参是 `f32`）。
#[inline]
fn amp_to_db_f32(amp: f64) -> f32 {
    if !amp.is_finite() || amp <= 1e-6 {
        AMP_DB_FLOOR
    } else {
        (20.0 * amp.log10()) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::biquad::{Biquad, Kind, State};

    const FS: f64 = 48000.0;
    /// 32768 点 ≈ 0.68 秒 @48k。**这个长度不是拍脑袋的**：测试里衰减最慢的一档是
    /// Q=4 @100Hz（极点半径 ≈ 0.9984 ⇒ 每样本 −0.014dB），32768 点就是 −467dB ——
    /// 远在 `tail_db < −100` 那条断言之下。真正的判据是那条断言，不是这个常量。
    const N: usize = 32768;

    /// 把一段 `Biquad` 包成测量要的逐样本闭包。
    fn biquad_closure(c: Biquad) -> impl FnMut(f64) -> f64 {
        let mut st = State::default();
        move |x| c.process(&mut st, x)
    }

    #[test]
    fn tail_level_db_reads_the_decay() {
        // 全程等幅 ⇒ 0dB
        assert!(tail_level_db(&vec![1.0; 100]).abs() < 1e-9);

        // 精确的台阶：前 90% 是 1.0，后 10% 是 1e-3 ⇒ 正好 −60dB。
        // 用台阶而不是指数，是为了**把「只看最后 10%」这条窗的口径本身**钉死：
        // 若实现改成「看整段」或「只看最后一个样本」，这条立刻挂。
        let mut step = vec![1.0f64; 1000];
        for v in step[900..].iter_mut() {
            *v = 1e-3;
        }
        assert!((tail_level_db(&step) + 60.0).abs() < 1e-9, "台阶应当给出 −60dB");

        // 全零要有个确定的答案，不能是 −∞（那会污染 JSON 与大小比较）
        assert_eq!(tail_level_db(&[0.0; 64]), -240.0);
        assert_eq!(tail_level_db(&[]), -240.0);
    }

    #[test]
    fn response_by_impulse_rejects_bad_length() {
        let c = Biquad::design(Kind::Peaking, 1000.0, 3.0, 1.0, FS).unwrap();
        assert!(response_by_impulse(biquad_closure(c), FS, 100).is_err());
    }

    /// **S0 的验收口径**：实测（脉冲响应 → FFT）与理论（解析式）对到 ±0.1dB。
    ///
    /// 覆盖全部 10 种类型 × 3 个中心频率 × 3 档增益 × 3 档 Q。**这条测试就是
    /// backlog L5 里那句「某滤波器在某频点的增益 = 理论值 ±0.1dB」。**
    #[test]
    fn impulse_measurement_matches_the_analytic_gain_within_a_tenth_of_a_db() {
        let mut comparable_total = 0usize;
        let mut all_total = 0usize;

        for kind in Kind::ALL {
            for f0 in [100.0, 1000.0, 10000.0] {
                for gain_db in [-12.0, 0.0, 6.0] {
                    for q in [0.5, 1.0, 4.0] {
                        if !kind.uses_gain() && gain_db != 0.0 {
                            continue; // 增益对这类滤波器无意义，别拿它当噪声
                        }
                        let c = Biquad::design(kind, f0, gain_db, q, FS).unwrap();
                        let r = response_by_impulse(biquad_closure(c), FS, N).unwrap();

                        // 前提：这次测量没有被截断污染。判据取 −100dB —— 远低于下面
                        // 那 0.1dB 的判据，所以它一旦不成立，先怀疑的是缓冲区长度。
                        assert!(
                            r.tail_db < -100.0,
                            "{} f0={f0} g={gain_db} q={q}：冲激响应没衰减干净（tail={}dB），\
                             这条测量结果不可信 —— 加长 fft_len 再来",
                            kind.name(),
                            r.tail_db
                        );

                        for (i, &f) in r.freqs.iter().enumerate() {
                            all_total += 1;
                            let theory = c.response_db(f, FS);
                            if theory > -60.0 {
                                comparable_total += 1;
                                assert!(
                                    (r.db[i] - theory).abs() <= 0.1,
                                    "{} f0={f0} g={gain_db} q={q} @ {f:.2}Hz：\
                                     实测 {}dB vs 理论 {}dB（差 {}dB）",
                                    kind.name(),
                                    r.db[i],
                                    theory,
                                    r.db[i] - theory
                                );
                            } else {
                                // 理论值已经沉到 −60dB 以下（陷波 / 阻带的零点附近）：
                                // 那里**不作深度承诺** —— 零点是一个点，实测只能给「离它
                                // 最近那一格」的值，两个数没有可比性。但仍然要求它确实沉
                                // 下去了（−40dB），否则「跳过」就变成了放过 bug。
                                assert!(
                                    r.db[i] < -40.0,
                                    "{} f0={f0} g={gain_db} q={q} @ {f:.2}Hz：\
                                     理论 {theory}dB 但实测只有 {}dB —— 该沉的地方没沉",
                                    kind.name(),
                                    r.db[i]
                                );
                            }
                        }
                    }
                }
            }
        }

        // 防止「跳过太多导致判据形同虚设」：可比点必须占绝大多数。
        //（−60dB 以下只出现在零点邻域，真实占比是个位数百分比。）
        let ratio = comparable_total as f64 / all_total as f64;
        assert!(
            ratio > 0.9,
            "可比点只占 {:.1}% —— 阈值是不是被调松了？",
            ratio * 100.0
        );
    }

    // ── `tone_level`：量的是**信号**，不是系统（与上面那批是两条独立通路）──

    const RATE: f64 = 48000.0;
    /// 8192 点 @48k ⇒ 格宽 48000/8192 = 5.859375Hz。
    const FFTN: usize = 8192;
    /// 满量程一半的正弦的理论电平。
    const HALF_SCALE_DB: f64 = -6.020599913279624;

    fn sine(rate: f64, freq: f64, n: usize, amp: f64) -> Vec<f64> {
        (0..n)
            .map(|k| amp * (2.0 * std::f64::consts::PI * freq * k as f64 / rate).sin())
            .collect()
    }

    #[test]
    fn tone_level_reads_a_bin_aligned_sine_exactly() {
        // 第 256 格正好是 1500Hz
        let t = tone_level(&sine(RATE, 1500.0, FFTN, 0.5), RATE).unwrap();
        assert!((t.freq_hz - 1500.0).abs() < 0.05, "频率 {}", t.freq_hz);
        assert!((t.db - HALF_SCALE_DB).abs() < 0.01, "电平 {} dBFS", t.db);
        assert!(
            t.db - t.floor_db > 60.0,
            "本底没拉开：主频 {}dBFS / 本底 {}dBFS",
            t.db,
            t.floor_db
        );
    }

    #[test]
    fn tone_level_is_not_fooled_by_a_tone_between_bins() {
        // 两个最坏位置：① 正好落在两个**原始**格中间（只读峰值格会低 1.4dB）；
        // ② 偏离峰值格 1/16 格 —— 8 倍零填充之后，这才是**填充网格**上的最坏位置。
        for bins in [256.5, 256.0 + 1.0 / 16.0] {
            let f = bins * RATE / FFTN as f64;
            let t = tone_level(&sine(RATE, f, FFTN, 0.5), RATE).unwrap();
            assert!(
                (t.db - HALF_SCALE_DB).abs() < 0.03,
                "{bins} 格：电平 {}dBFS（应为 {HALF_SCALE_DB}）—— 扇贝损失没补回来",
                t.db
            );
            assert!(
                (t.freq_hz - f).abs() < 0.15,
                "{bins} 格：频率 {} 应为 {f}",
                t.freq_hz
            );
        }
    }

    #[test]
    fn tone_level_round_trips_through_a_real_wav() {
        // gen → 写盘 → 读回 → 量。t9 那趟验收的单元版（少了 render 那一步）。
        let a = crate::gen::tone(48000, 1, 1500.0, 0.2, 0.5).unwrap();
        let back = crate::wav::decode(&crate::wav::encode(&a).unwrap()).unwrap();
        let t = tone_level(&back.samples, 48000.0).unwrap();
        assert!((t.freq_hz - 1500.0).abs() < 0.05, "频率 {}", t.freq_hz);
        // 16 位量化误差远在 0.01dB 之下
        assert!((t.db - HALF_SCALE_DB).abs() < 0.01, "电平 {}dBFS", t.db);
    }

    #[test]
    fn tone_level_rejects_bad_input() {
        assert!(tone_level(&[0.0; 63], RATE).is_err(), "太短");
        assert!(tone_level(&[0.0; 1024], 0.0).is_err(), "采样率 0");
    }

    #[test]
    fn tone_level_of_silence_is_a_floor_not_a_panic() {
        let t = tone_level(&[0.0; 2048], RATE).unwrap();
        assert!(t.db < -200.0, "静音的电平 {}dBFS", t.db);
        assert!(t.floor_db.is_finite());
    }

    // ── 耳机频响曲线：解析 / 插值 / 预测 ─────────────────────────────

    #[test]
    fn parse_headphone_fr_txt_eats_the_community_file_shapes() {
        // 一份「什么脏东西都有」的导出：BOM、三种注释、表头、逗号 / 制表 / 空格、
        // 单位后缀、乱序、重复频率、`0` 频率、纯垃圾行。
        let text = "\u{feff}# Squiglink export\r\n\
                    * generated by something\n\
                    // third comment style\n\
                    ; and a fourth\n\
                    Frequency, SPL (dB)\n\
                    2000, 4.0\n\
                    20\t-6.0\n\
                    1k,1.5\n\
                    100  0.0\n\
                    1000,9.9\n\
                    0,5.0\n\
                    junk line here\n\
                    50,\n";
        let f = parse_headphone_fr_txt(text);

        // 20 / 100 / 1000 / 2000 四个点；1000 重复取先出现的那个；0Hz 被丢掉。
        let freqs: Vec<f32> = f.iter().map(|p| p.0).collect();
        assert_eq!(freqs, vec![20.0, 100.0, 1000.0, 2000.0], "{f:?}");
        let spl: Vec<f32> = f.iter().map(|p| p.1).collect();
        assert_eq!(spl, vec![-6.0, 0.0, 1.5, 4.0], "{f:?}");

        // 空 / 全注释的文件解析出空表 —— 解析这一层不做政策判断。
        assert!(parse_headphone_fr_txt("").is_empty());
        assert!(parse_headphone_fr_txt("# only a comment\n* and another\n").is_empty());
    }

    #[test]
    fn interpolate_fr_db_is_logarithmic_and_clamps_at_both_ends() {
        // 20Hz → -6dB、20kHz → +6dB：对数轴上 632.45Hz（= 20·10^1.5，正好是两端的中点）
        // 处的值必须是 **0dB**；在线性轴上同一个点会落在 +3dB 附近。
        let curve = vec![(20.0f32, -6.0f32), (20_000.0, 6.0)];
        let mid = interpolate_fr_db(&curve, 632.455_5);
        assert!(mid.abs() < 1e-3, "632Hz 处是 {mid}dB，应为 0（对数插值）");
        // 反过来再钉一次，且**两个端点差距更大**，让「线性轴」与「对数轴」给不出同一个
        // 答案：20Hz → 0dB、20000Hz → +20dB。32 倍处（640Hz = 20·32）在对数轴上是
        // ln32/ln1000 = 0.5017 ⇒ +10.03dB；线性轴上同一个点只有 +0.62dB。两者差 9dB
        // 以上，这条判据就不靠舍入活着了。
        let wide = vec![(20.0f32, 0.0f32), (20_000.0, 20.0)];
        let log_value = interpolate_fr_db(&wide, 640.0);
        let log_expect = 20.0 * (32.0f32).ln() / (1000.0f32).ln();
        assert!(
            (log_value - log_expect).abs() < 1e-3,
            "640Hz 处是 {log_value}dB，应为 {log_expect}（对数插值；线性轴会给 +0.62）"
        );

        // 两端之外**夹住**，不外推。
        assert_eq!(interpolate_fr_db(&curve, 1.0), -6.0);
        assert_eq!(interpolate_fr_db(&curve, 48_000.0), 6.0);
        // 空曲线 = 中性 0dB；单点曲线 = 那一个值。
        assert_eq!(interpolate_fr_db(&[], 1000.0), 0.0);
        assert_eq!(interpolate_fr_db(&[(1000.0, 3.0)], 20.0), 3.0);
    }

    #[test]
    fn compute_predicted_curve_adds_the_headphone_on_the_dsp_axis() {
        let dsp = vec![(100.0f32, 0.0f32), (1000.0, -3.0), (10_000.0, 2.0)];
        // 一条平坦 +4dB 的耳机曲线 ⇒ 预测曲线逐点 = DSP + 4。
        let flat = vec![(20.0f32, 4.0f32), (20_000.0, 4.0)];
        let p = compute_predicted_curve(&dsp, &flat);
        assert_eq!(p.len(), 3);
        for (pt, want) in p.iter().zip([4.0f32, 1.0, 6.0]) {
            assert!(
                (pt.combined_db - want).abs() < 1e-4,
                "@{}Hz：{} 应为 {want}",
                pt.freq_hz,
                pt.combined_db
            );
            assert!((pt.headphone_db - 4.0).abs() < 1e-4);
        }

        // 没加载曲线 ⇒ 预测曲线与 DSP 曲线**逐点相同**（这正是「没曲线」该有的样子）。
        let same = compute_predicted_curve(&dsp, &[]);
        assert_eq!(same.len(), dsp.len());
        for (pt, &(f, d)) in same.iter().zip(&dsp) {
            assert_eq!(pt.freq_hz, f);
            assert_eq!(pt.dsp_db, d);
            assert_eq!(pt.headphone_db, 0.0);
            assert_eq!(pt.combined_db, d);
        }

        // 非法频率的点被跳过（对数轴上没有它的位置）。
        let bad = vec![(0.0f32, 1.0f32), (-5.0, 1.0), (100.0, 1.0)];
        assert_eq!(compute_predicted_curve(&bad, &[]).len(), 1);
    }

    // ── Post-DSP 探针 ────────────────────────────────────────────────

    #[test]
    fn post_dsp_probe_reports_rms_peak_headroom_and_clipping() {
        let mut probe = PostDspProbe::new();
        // 满量程一半的正弦：pre = post（没有处理），RMS = 0.5/√2、峰值 = 0.5。
        let x = sine(48000.0, 1000.0, 4800, 0.5);
        probe.push_block(&x, &x, 0.0);
        let s = probe.snapshot();

        assert_eq!(probe.samples(), 4800);
        let want_rms = 20.0 * (0.353_553_39f32).log10();
        assert!((s.pre_rms_db - want_rms).abs() < 0.02, "pre {}", s.pre_rms_db);
        assert!((s.post_rms_db - want_rms).abs() < 0.02, "post {}", s.post_rms_db);
        assert!((s.post_peak_db - 20.0 * 0.5f32.log10()).abs() < 0.02, "峰值 {}", s.post_peak_db);
        // 余量 = 0dBFS − 峰值 ≈ +6.02dB
        assert!((s.headroom_db - 6.02).abs() < 0.02, "余量 {}", s.headroom_db);
        assert!(!s.clipped);
        assert_eq!(s.limiter_gr_db, 0.0);

        // 越界：0.7 → 1.4 ⇒ clipped、余量为负。
        let hot: Vec<f64> = x.iter().map(|v| v * 2.8).collect();
        let mut p2 = PostDspProbe::new();
        p2.push_block(&x, &hot, 3.0);
        let s2 = p2.snapshot();
        assert!(s2.clipped, "{s2:?}");
        assert!(s2.headroom_db < 0.0, "余量 {} 应为负", s2.headroom_db);
        assert!((s2.limiter_gr_db - 3.0).abs() < 1e-6, "限幅 {}", s2.limiter_gr_db);
        // pre 的口径与 post 分开：pre 仍是素材本身的电平。
        assert!((s2.pre_rms_db - s.pre_rms_db).abs() < 1e-6);
    }

    #[test]
    fn post_dsp_probe_of_a_silent_block_is_a_floor_not_a_panic() {
        let mut p = PostDspProbe::new();
        let s = p.snapshot();
        assert_eq!(s, ProbeSnapshot::silent(), "空探针应等于 silent()");
        assert_eq!(s.pre_rms_db, -120.0);
        assert_eq!(s.headroom_db, 120.0);

        p.push_block(&[0.0; 64], &[0.0; 64], 0.0);
        let s = p.snapshot();
        assert_eq!(s.post_peak_db, -120.0);
        assert!(!s.clipped);
        // 读表**不清零**；`clear` 才是「开始下一块」。
        assert_eq!(p.samples(), 64);
        p.clear();
        assert_eq!(p.samples(), 0);
        assert_eq!(p.snapshot(), ProbeSnapshot::silent());
    }
}
