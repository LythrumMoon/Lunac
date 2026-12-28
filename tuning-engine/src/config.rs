// ── 链配置的 JSON 形态与校验 ── 见 docs/ai-spec.md §4.10
//
// 配置是引擎**唯一的对外输入面**（面板按钮、AI 下参数、命令行 `check` 走的都是它），
// 所以「什么算合法」必须在这里一次说清。核心口径只有一条：
// **写了用不上的字段就报错，绝不静默忽略** —— 「给 low_pass 配了 gain_db」如果被忽略，
// 用户会以为那个增益生效了，等测出来没变化再去查 DSP，方向就全错了。
//
// 校验分两层，分工要守住：
//   · 这里管**策略**（增益别超 ±30dB、用不上的字段要删、频率落在音频带内）；
//   · `biquad::design` 只管**数学上会炸**的入参。
//   ⇒ 换个调用方（比如将来 AI 直接下参数）也绕不过这两道。

use serde::{Deserialize, Serialize};

use crate::biquad::Kind;

/// 单段增益上限。超过这个数基本是**单位写错**（把 dB 当线性倍数填了），
/// 而且 ±30dB 已远超任何合理的校正量。
pub const MAX_GAIN_DB: f64 = 30.0;

/// 预增益的绝对值上限。preamp 只用来**为削波腾出余量**，不是增益段。
pub const MAX_PREAMP_DB: f64 = 60.0;

/// 全局延迟的上限（毫秒）。EAPO 对 Delay 没有硬上限，但 5s 已远超「对齐扬声器 / 声场」
/// 的合理量级，而更大的值意味着一条 5s×fs 的延迟线（48k 下 ~1MB/声道）—— 上限在这里挡住。
pub const MAX_DELAY_MS: f64 = 5000.0;

/// 没写 `q` 时的缺省值：1/√2 = 0.7071…（巴特沃斯，最平坦）。
pub const DEFAULT_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// 单边衰减（damping）的下限幅度。与 `MAX_GAIN_DB` 同一个量级、同一条理由：
/// 超过 30dB 基本是把「dB 当线性倍数」填错了。取值区间是 `-30.0..=0.0`
///（0 = 不衰减，衰减只能是「变小」，正数在这里没有物理意义）。
pub const MAX_DAMPING_DB: f64 = 30.0;

/// 单边延迟的上限（微秒）。50ms 已远超扬声器对齐 / 声场需要的量级，
/// 再大就不是「微调」而是另一条延迟线了。取值区间 `0.0..=50_000.0`。
pub const MAX_STEREO_DELAY_US: f64 = 50_000.0;

/// 立体声宽度上限。1.0 = 原始宽度，0.0 = 完全单声道，2.0 = 侧信号翻倍。
pub const MAX_STEREO_WIDTH: f64 = 2.0;

/// EQ 段数安全上限：32 段（旧 16 段配置照旧合法，超出直接拒绝）。
pub const MAX_EQ_BANDS: usize = 32;

/// 限幅与动态压缩器的合法区间（与其它字段同一套 `check_range` 口径）。
pub const MIN_LIMITER_CEILING_DB: f64 = -24.0;
pub const MIN_LIMITER_THRESHOLD_DB: f64 = -60.0;
pub const MIN_LIMITER_RATIO: f64 = 1.0;
pub const MAX_LIMITER_RATIO: f64 = 20.0;
/// 超低频激励截止频率上限（Hz）。
pub const MAX_SUB_BASS_CUTOFF_HZ: f64 = 500.0;

/// 交叉馈送（crossfeed）的实现口径。
///
/// 两种都是「把对侧信号混一点进来压低耳机听感的左右分离」，差别只在网络形式：
/// 这里只做**命名**与配置面，DSP 实现属于后续批次。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossfeedMode {
    /// 关（缺省）。老配置不带这个字段，即落在这里。
    #[default]
    Off,
    /// Jan Meier 的两级网络（一阶低通 + 混合）。
    JanMeier,
    /// Chu Moy 的经典交叉馈送网络。
    ChuMoy,
}

/// 一段滤波器 —— **校验并归一化之后**的形态：每个字段都是定值，不再有 `Option`，
/// 下游（`chain`）拿到就能直接 `design`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Filter {
    pub kind: Kind,
    pub freq_hz: f64,
    /// 只有 `peaking` / `low_shelf` / `high_shelf` 有增益，其余类型恒为 0。
    pub gain_db: f64,
    /// 一阶类型用不上 Q，这里给的是 `DEFAULT_Q`（不参与设计）。
    pub q: f64,
}

/// 限幅与动态压缩：硬/软膝盖峰值限幅 + 平滑包络压缩防炸耳。
///
/// `ceiling_db` 是绝对峰值天花板，`threshold_db` 以上按 `ratio` 压缩。
/// 缺省 `enabled = false` ⇒ 老配置逐位直通。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimiterConfig {
    pub enabled: bool,
    pub ceiling_db: f64,
    pub threshold_db: f64,
    pub ratio: f64,
}

impl Default for LimiterConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            ceiling_db: -0.5,
            threshold_db: -12.0,
            ratio: 4.0,
        }
    }
}

/// 等响度补偿：低音量时用轻量化低 / 高频 shelf 柔和补偿。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoudnessConfig {
    pub enabled: bool,
    /// 0.0..=1.0：补偿强度。
    pub amount: f64,
}

impl Default for LoudnessConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            amount: 0.0,
        }
    }
}

/// 电子管温润染色：轻微不对称软削波，偶次谐波润色。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TubeWarmthConfig {
    pub enabled: bool,
    /// 0.0..=1.0：驱动量（越大染色与软削波越明显）。
    pub drive: f64,
}

impl Default for TubeWarmthConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            drive: 0.0,
        }
    }
}

/// 超低频激励：低通谐波增强下潜而不轰头。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SubBassConfig {
    pub enabled: bool,
    /// 0.0..=1.0：激励强度。
    pub amount: f64,
    /// 低通截止频率（Hz），缺省 85。
    pub cutoff_hz: f64,
}

impl Default for SubBassConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            amount: 0.0,
            cutoff_hz: 85.0,
        }
    }
}

/// 虚拟扬声器阵列里的一枚扬声器（空间引擎与前端雷达图共用的读写结构）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VirtualSpeaker {
    pub id: String,
    pub name: String,
    pub role: String,
    pub azimuth: f64,
    pub elevation: f64,
    pub distance: f64,
    pub feed: String,
    pub gain_db: f64,
    pub delay_ms: f64,
    pub mute: bool,
    pub solo: bool,
}

impl Default for VirtualSpeaker {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            role: String::new(),
            azimuth: 0.0,
            elevation: 0.0,
            distance: 1.0,
            feed: String::new(),
            gain_db: 0.0,
            delay_ms: 0.0,
            mute: false,
            solo: false,
        }
    }
}

/// 一条效果链。**顺序即处理顺序**。
///
/// 处理顺序（`ChainRuntime` 里）：① preamp → ② 各段双二阶 → ③ 延迟 → ④ 声道复制。
#[derive(Debug, Clone, PartialEq)]
pub struct ChainConfig {
    pub preamp_db: f64,
    pub filters: Vec<Filter>,
    /// 全局延迟（毫秒）。0 = 不延迟。**所有声道同量**（EAPO 的 `Delay` 也是这个语义）。
    /// 延迟只改相位、不改幅度 ⇒ 对频响判据（±0.1dB）无影响。
    pub delay_ms: f64,
    /// 声道复制：处理后把 `from` 声道的样本写进 `to` 声道（EAPO 的 channel copy 语义）。
    /// **声道下标在 config 层不校验**（这里不知道声道数），由 `ChainRuntime::new` 兜底。
    pub channel_copy: Vec<(usize, usize)>,
    /// 卷积用的脉冲响应（IR）WAV 路径（可选，EAPO 的 `Convolution` 语义）。
    ///
    /// config 层只做「非空」这一道**形态**校验；能不能读出来、采样率 / 声道数是否匹配，
    /// 要等 `Chain::build` 拿到渲染流的采样率才判得了（配置层不碰文件系统）。
    pub convolution: Option<String>,
    /// 条件段（EAPO 的 `If / Else` 语义）：**按声道**决定这一段滤波器组作用在哪条声道。
    /// 条件目前只有「声道」一种；设备等条件要等 S3 多设备时再加（见 backlog L5）。
    pub cond_blocks: Vec<CondBlock>,
    /// 左右平衡：-1.0 全左，0.0 居中，+1.0 全右。
    pub balance: f64,
    /// 左声道衰减（dB，`-30.0..=0.0`）。0 = 不衰减。
    pub left_damping_db: f64,
    /// 右声道衰减（dB）。0 = 不衰减。
    pub right_damping_db: f64,
    /// 左声道延迟（微秒，`0.0..=50_000.0`）。0 = 不延迟。
    pub left_delay_us: f64,
    /// 右声道延迟（微秒）。0 = 不延迟。
    pub right_delay_us: f64,
    /// 交叉馈送模式。
    pub crossfeed_mode: CrossfeedMode,
    /// 交叉馈送强度（`0.0..=1.0`）。只在 `crossfeed_mode != Off` 时有意义。
    pub crossfeed_strength: f64,
    /// 立体声宽度（`0.0..=2.0`）。1.0 = 原始宽度。
    pub stereo_width: f64,
    /// 自动预增益：按滤波器组的正向最大增益反推 preamp，避免削波。
    pub auto_preamp: bool,
    /// 限幅与动态压缩。
    pub limiter: LimiterConfig,
    /// 等响度补偿。
    pub loudness: LoudnessConfig,
    /// 电子管温润染色。
    pub tube_warmth: TubeWarmthConfig,
    /// 超低频激励。
    pub sub_bass: SubBassConfig,
    /// 虚拟扬声器阵列（可选；旧配置为空数组）。
    pub virtual_speakers: Vec<VirtualSpeaker>,
}

impl Default for ChainConfig {
    /// **手写而不是 `derive`**：新加的几个字段不是「零值即缺省」——
    /// `stereo_width` 的缺省是 1.0（0 会变成单声道）、`crossfeed_strength` 是 0.5。
    /// 这两条一旦写成 derive，`ChainConfig::default()` 与 `from_json("{}")` 就会分家。
    fn default() -> Self {
        ChainConfig {
            preamp_db: 0.0,
            filters: Vec::new(),
            delay_ms: 0.0,
            channel_copy: Vec::new(),
            convolution: None,
            cond_blocks: Vec::new(),
            balance: 0.0,
            left_damping_db: 0.0,
            right_damping_db: 0.0,
            left_delay_us: 0.0,
            right_delay_us: 0.0,
            crossfeed_mode: CrossfeedMode::Off,
            crossfeed_strength: 0.5,
            stereo_width: 1.0,
            auto_preamp: false,
            limiter: LimiterConfig::default(),
            loudness: LoudnessConfig::default(),
            tube_warmth: TubeWarmthConfig::default(),
            sub_bass: SubBassConfig::default(),
            virtual_speakers: Vec::new(),
        }
    }
}

/// 一段**条件滤波器组**：`channel` 命中走 `then`，不命中走 `else_filters`。
///
/// 「条件」刻意只做成**静态（按声道）**的：这样它在 `ChainRuntime::new` 里就能定下每条声道
/// 实际要跑哪一串滤波器，不必逐样本求值。EAPO 的 `If` 还支持设备 / `not` / `and` / `or`，
/// 那些等有真实用例（S3 按设备切配置）再加 —— 先只落「某条声道单独校正」这个最常用的形态。
#[derive(Debug, Clone, PartialEq)]
pub struct CondBlock {
    /// 命中的声道下标。**这里不校验它是否越界**（不知道声道数），由 `ChainRuntime::new` 兜底。
    pub channel: usize,
    /// 命中时应用的滤波器（顺序即处理顺序）。
    pub then: Vec<Filter>,
    /// 不命中时应用的滤波器。空 = 不做任何事（这就是「If 没有 Else 分支」）。
    pub else_filters: Vec<Filter>,
}

impl ChainConfig {
    /// 解析 + 逐条校验。`sample_rate` 用来判频率是否越过 Nyquist。
    pub fn from_json(json: &str, sample_rate: f64) -> Result<ChainConfig, String> {
        if !sample_rate.is_finite() || sample_rate <= 0.0 {
            return Err(format!("采样率非法：{sample_rate}"));
        }
        let raw: RawConfig = serde_json::from_str(strip_bom(json))
            .map_err(|e| format!("配置 JSON 解析失败：{e}"))?;

        if !raw.preamp_db.is_finite() || raw.preamp_db.abs() > MAX_PREAMP_DB {
            return Err(format!(
                "preamp_db 必须是 ±{MAX_PREAMP_DB} dB 内的有限值，收到 {}",
                raw.preamp_db
            ));
        }

        let nyquist = sample_rate / 2.0;
        let mut filters = Vec::with_capacity(raw.filters.len());
        for (i, rf) in raw.filters.into_iter().enumerate() {
            filters.push(convert(i, rf, nyquist)?);
        }
        // GraphicEQ（参照 EqualizerAPO 的 `GraphicEQ: f1 g1; f2 g2; ...`）：解析期**展开**
        // 成 peaking 段追加到表尾。为什么不新增一种 `Kind` —— 它不是一个滤波器，而是一组
        // 等间距/自定义间距的 peaking；展开成既有段后，链、渲染、测量、±0.1dB 判据全部
        // 天然复用，`ChainConfig` 的结构也不必动（配置层加字段不影响下游与老配置）。
        filters.extend(expand_graphic_eq(&raw.graphic_eq, nyquist)?);
        // 段数安全上限 32 段（兼容旧 16 段配置）：再多意味着把整条 EQ 塞进实时内环，
        // 既拖慢逐样本处理，也多半是配置写错了。
        if filters.len() > MAX_EQ_BANDS {
            return Err(format!(
                "滤波器段数 {} 超过上限 {MAX_EQ_BANDS} 段，请删掉用不上的段",
                filters.len()
            ));
        }

        if !raw.delay_ms.is_finite() || raw.delay_ms < 0.0 || raw.delay_ms > MAX_DELAY_MS {
            return Err(format!(
                "delay_ms 必须是 0..={MAX_DELAY_MS} 内的有限值，收到 {}",
                raw.delay_ms
            ));
        }
        // 声道下标在 config 层不校验（这里不知道声道数）—— 交给 `ChainRuntime::new`。
        let channel_copy = raw.channel_copy.into_iter().map(|c| (c.from, c.to)).collect();

        // 卷积的 IR 路径：只挡「空路径」这一种**明显写错**。写了一个空串通常意味着用户以为
        // 「留空 = 关掉卷积」，但那样更像拼错字段 —— 报错比静默当成「没有卷积」更安全
        //（同「写了用不上的字段一律报错」这条口径）。两端空白顺手去掉（Windows 路径常被引号包住）。
        let convolution = match raw.convolution {
            None => None,
            Some(p) => {
                let t = p.trim();
                if t.is_empty() {
                    return Err("convolution 必须是一个非空的 IR WAV 路径".to_string());
                }
                Some(t.to_string())
            }
        };

        // 条件段（If / Else）：每段的两串滤波器都走与普通段**同一套**转换 / 校验
        //（`convert`），只是报错前缀换成「if_else 第 N 个块（声道 X）的 then / else」——
        // 长配置里得能一眼定位到是哪一段的哪一边。
        let mut cond_blocks = Vec::with_capacity(raw.if_else.len());
        for (bi, rb) in raw.if_else.into_iter().enumerate() {
            let RawCondBlock {
                channel,
                then: raw_then,
                else_: raw_else,
            } = rb;
            let block_no = bi + 1;
            let mut then = Vec::with_capacity(raw_then.len());
            for (i, rf) in raw_then.into_iter().enumerate() {
                then.push(convert(i, rf, nyquist).map_err(|e| {
                    format!("if_else 第 {block_no} 个块（声道 {channel}）的 then：{e}")
                })?);
            }
            let mut else_filters = Vec::with_capacity(raw_else.len());
            for (i, rf) in raw_else.into_iter().enumerate() {
                else_filters.push(convert(i, rf, nyquist).map_err(|e| {
                    format!("if_else 第 {block_no} 个块（声道 {channel}）的 else：{e}")
                })?);
            }
            // 两边都空 = 这一段什么也不做。**不许静默存在**：它看起来像一段配置，实际是个摆设
            //（同「写了用不上的字段一律报错」）。
            if then.is_empty() && else_filters.is_empty() {
                return Err(format!(
                    "if_else 第 {block_no} 个块（声道 {channel}）：then 与 else 都是空的 —— \
                     这一段什么也不做，请删掉它"
                ));
            }
            cond_blocks.push(CondBlock {
                channel,
                then,
                else_filters,
            });
        }

        // ── 立体声 / 通道微调（Phase 2）──
        // 口径与上面一致：非有限值、越界一律报错并带上字段名与合法区间。
        // 这些字段**不影响**滤波器组的校验，逐个独立判，报错信息里点名到字段。
        check_range("balance", raw.balance, -1.0, 1.0)?;
        check_range("left_damping_db", raw.left_damping_db, -MAX_DAMPING_DB, 0.0)?;
        check_range("right_damping_db", raw.right_damping_db, -MAX_DAMPING_DB, 0.0)?;
        check_range("left_delay_us", raw.left_delay_us, 0.0, MAX_STEREO_DELAY_US)?;
        check_range("right_delay_us", raw.right_delay_us, 0.0, MAX_STEREO_DELAY_US)?;
        check_range("crossfeed_strength", raw.crossfeed_strength, 0.0, 1.0)?;
        check_range("stereo_width", raw.stereo_width, 0.0, MAX_STEREO_WIDTH)?;

        // ── 新增 4 枚效果器 + 虚拟扬声器阵列（缺省中性，旧配置不受影响）──
        check_range(
            "limiter.ceiling_db",
            raw.limiter.ceiling_db,
            MIN_LIMITER_CEILING_DB,
            0.0,
        )?;
        check_range(
            "limiter.threshold_db",
            raw.limiter.threshold_db,
            MIN_LIMITER_THRESHOLD_DB,
            0.0,
        )?;
        check_range(
            "limiter.ratio",
            raw.limiter.ratio,
            MIN_LIMITER_RATIO,
            MAX_LIMITER_RATIO,
        )?;
        check_range("loudness.amount", raw.loudness.amount, 0.0, 1.0)?;
        check_range("tube_warmth.drive", raw.tube_warmth.drive, 0.0, 1.0)?;
        check_range("sub_bass.amount", raw.sub_bass.amount, 0.0, 1.0)?;
        let max_cutoff = MAX_SUB_BASS_CUTOFF_HZ.min(nyquist);
        if !raw.sub_bass.cutoff_hz.is_finite()
            || raw.sub_bass.cutoff_hz <= 0.0
            || raw.sub_bass.cutoff_hz > max_cutoff
        {
            return Err(format!(
                "sub_bass.cutoff_hz 必须落在 (0, {max_cutoff}] 之间，收到 {}",
                raw.sub_bass.cutoff_hz
            ));
        }
        for (i, speaker) in raw.virtual_speakers.iter().enumerate() {
            let n = i + 1;
            check_range(
                &format!("virtual_speakers 第 {n} 个 azimuth"),
                speaker.azimuth,
                -180.0,
                180.0,
            )?;
            check_range(
                &format!("virtual_speakers 第 {n} 个 elevation"),
                speaker.elevation,
                -90.0,
                90.0,
            )?;
            check_range(
                &format!("virtual_speakers 第 {n} 个 distance"),
                speaker.distance,
                0.0,
                50.0,
            )?;
            check_range(
                &format!("virtual_speakers 第 {n} 个 gain_db"),
                speaker.gain_db,
                -MAX_GAIN_DB,
                MAX_GAIN_DB,
            )?;
            check_range(
                &format!("virtual_speakers 第 {n} 个 delay_ms"),
                speaker.delay_ms,
                0.0,
                MAX_DELAY_MS,
            )?;
        }

        Ok(ChainConfig {
            preamp_db: raw.preamp_db,
            filters,
            delay_ms: raw.delay_ms,
            channel_copy,
            convolution,
            cond_blocks,
            balance: raw.balance,
            left_damping_db: raw.left_damping_db,
            right_damping_db: raw.right_damping_db,
            left_delay_us: raw.left_delay_us,
            right_delay_us: raw.right_delay_us,
            crossfeed_mode: raw.crossfeed_mode,
            crossfeed_strength: raw.crossfeed_strength,
            stereo_width: raw.stereo_width,
            auto_preamp: raw.auto_preamp,
            limiter: raw.limiter,
            loudness: raw.loudness,
            tube_warmth: raw.tube_warmth,
            sub_bass: raw.sub_bass,
            virtual_speakers: raw.virtual_speakers,
        })
    }

    pub fn len(&self) -> usize {
        self.filters.len()
    }

    pub fn is_empty(&self) -> bool {
        self.filters.is_empty()
    }
}

/// 去掉开头的 UTF-8 BOM。
///
/// Windows 上记事本、PowerShell 的 `Set-Content -Encoding UTF8` 都会写 BOM，而
/// `serde_json` 不认它 ⇒ 报「expected value at line 1 column 1」。用户对着一个**看起来
/// 完全正常**的配置文件查半天，方向全错。这条不是洁癖，是实际会踩的坑（本仓的构建脚本
/// 就被 BOM 咬过一次）。
fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

/// 标量字段的区间校验（闭区间）。非有限值（NaN / inf）一律先挡掉 ——
/// 它们能通过任何比较而不报错，是最容易被静默带进 DSP 的一类输入。
///
/// `pub(crate)` 是因为 `eapo` 那边的范围校验必须与这里**同一套口径**
///（否则「JSON 里 50000us 合法、EAPO 文本里 50000us 非法」这种分家迟早会咬人）。
pub(crate) fn check_range(name: &str, v: f64, lo: f64, hi: f64) -> Result<(), String> {
    if !v.is_finite() || v < lo || v > hi {
        return Err(format!(
            "{name} 必须是 {lo}..={hi} 内的有限值，收到 {v}"
        ));
    }
    Ok(())
}

/// 把一条「原始」滤波器变成「归一化」滤波器，顺路把该报的错报全。
///
/// 报错一律带 **`第 N 段`**（从 1 数起）—— 配置长了以后，「哪个字段非法」不够用，
/// 得能一眼定位到是第几段。
fn convert(i: usize, rf: RawFilter, nyquist: f64) -> Result<Filter, String> {
    let n = i + 1;
    let kind = Kind::parse(&rf.kind).map_err(|e| format!("第 {n} 段：{e}"))?;

    if !rf.freq_hz.is_finite() || rf.freq_hz <= 0.0 || rf.freq_hz >= nyquist {
        return Err(format!(
            "第 {n} 段（{}）：freq_hz 必须落在 (0, {nyquist}) 之间，收到 {}",
            kind.name(),
            rf.freq_hz
        ));
    }

    let gain_db = match (kind.uses_gain(), rf.gain_db) {
        (true, None) => {
            return Err(format!(
                "第 {n} 段（{}）：这种类型必须给 gain_db",
                kind.name()
            ))
        }
        (false, Some(g)) => {
            return Err(format!(
                "第 {n} 段（{}）：这种类型没有增益，请删掉 gain_db（收到 {g}）",
                kind.name()
            ))
        }
        (true, Some(g)) => {
            if !g.is_finite() || g.abs() > MAX_GAIN_DB {
                return Err(format!(
                    "第 {n} 段（{}）：gain_db 必须是 ±{MAX_GAIN_DB} dB 内的有限值，收到 {g}",
                    kind.name()
                ));
            }
            g
        }
        (false, None) => 0.0,
    };

    let q = match rf.q {
        // 缺省即巴特沃斯；一阶用不上 Q，给同一个定值免得下游到处判 Option
        None => DEFAULT_Q,
        Some(q) => {
            if kind.order() == 1 {
                return Err(format!(
                    "第 {n} 段（{}）：一阶滤波器没有 Q，请删掉 q（收到 {q}）",
                    kind.name()
                ));
            }
            if !q.is_finite() || q <= 0.0 {
                return Err(format!(
                    "第 {n} 段（{}）：Q 必须是正的有限值，收到 {q}",
                    kind.name()
                ));
            }
            q
        }
    };

    Ok(Filter {
        kind,
        freq_hz: rf.freq_hz,
        gain_db,
        q,
    })
}

// ── 只用于接 JSON 的原始形态 ──
//
// `Option` 是**必须的**：要能区分「没写 gain_db」和「写了 gain_db: 0」——
// 前者在 peaking 上是漏填，后者在 low_pass 上是写错，两种都得报错。

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    preamp_db: f64,
    #[serde(default)]
    filters: Vec<RawFilter>,
    /// GraphicEQ：一组「中心频率 + 增益」，解析期展开成 peaking 段（见 `expand_graphic_eq`）。
    #[serde(default)]
    graphic_eq: Vec<RawGraphicBand>,
    /// 全局延迟（毫秒）。
    #[serde(default)]
    delay_ms: f64,
    /// 声道复制（`[{ from, to }]`）。
    #[serde(default)]
    channel_copy: Vec<RawCopy>,
    /// 卷积用的脉冲响应 WAV 路径。
    #[serde(default)]
    convolution: Option<String>,
    /// 条件段（`If / Else`）：`[{ channel, then: [...], else: [...] }]`。
    #[serde(default)]
    if_else: Vec<RawCondBlock>,
    /// 左右平衡。
    #[serde(default)]
    balance: f64,
    /// 左声道衰减（dB）。
    #[serde(default)]
    left_damping_db: f64,
    /// 右声道衰减（dB）。
    #[serde(default)]
    right_damping_db: f64,
    /// 左声道延迟（微秒）。
    #[serde(default)]
    left_delay_us: f64,
    /// 右声道延迟（微秒）。
    #[serde(default)]
    right_delay_us: f64,
    /// 交叉馈送模式（`off` / `jan_meier` / `chu_moy`）。
    #[serde(default)]
    crossfeed_mode: CrossfeedMode,
    /// 交叉馈送强度。缺省 0.5，所以不能用 `#[serde(default)]`（那是 `Default::default()` = 0.0）。
    #[serde(default = "default_crossfeed_strength")]
    crossfeed_strength: f64,
    /// 立体声宽度。缺省 1.0（0.0 会变成单声道）。
    #[serde(default = "default_stereo_width")]
    stereo_width: f64,
    /// 自动预增益。
    #[serde(default)]
    auto_preamp: bool,
    /// 限幅与动态压缩（缺省中性）。
    #[serde(default)]
    limiter: LimiterConfig,
    /// 等响度补偿（缺省中性）。
    #[serde(default)]
    loudness: LoudnessConfig,
    /// 电子管温润染色（缺省中性）。
    #[serde(default)]
    tube_warmth: TubeWarmthConfig,
    /// 超低频激励（缺省中性）。
    #[serde(default)]
    sub_bass: SubBassConfig,
    /// 虚拟扬声器阵列（可选）。
    #[serde(default)]
    virtual_speakers: Vec<VirtualSpeaker>,
}

fn default_crossfeed_strength() -> f64 {
    0.5
}

fn default_stereo_width() -> f64 {
    1.0
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCondBlock {
    /// 命中的声道下标。
    channel: usize,
    /// 命中时应用的滤波器（必填；可以为空数组，但 then 与 else 不能同时为空）。
    then: Vec<RawFilter>,
    /// 不命中时应用的滤波器（`else` 是 Rust 关键字，字段名靠 `rename` 接回来）。
    #[serde(default, rename = "else")]
    else_: Vec<RawFilter>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCopy {
    from: usize,
    to: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGraphicBand {
    freq_hz: f64,
    gain_db: f64,
}

/// 把 GraphicEQ 展开成 peaking 段（RBJ 的「带宽倍频程 ↔ Q」关系）。
///
/// 每段的 Q 由**相邻频点的对数间距**折算：带宽（倍频程）取左右邻居间距的均值（端点用
/// 单侧，只有一个频点时按 1 倍频程兜底），再按 `Q = 1 / (2·sinh(ln2/2 · BW))` 换算 ——
/// 这正是 Audio EQ Cookbook 里 peaking 的 BW↔Q 定义，所以「等间隔 1/3 倍频程」和
/// 「自定义疏密」都能得到合理的带宽容差。
///
/// 校验与 `filters` 同一套口径（越界 / 非有限都报、且带段号），另加一条：**频点必须
/// 严格升序** —— Q 靠邻居推导，乱序会把带宽算成一个负数式的东西。
fn expand_graphic_eq(bands: &[RawGraphicBand], nyquist: f64) -> Result<Vec<Filter>, String> {
    if bands.is_empty() {
        return Ok(Vec::new());
    }
    for (i, b) in bands.iter().enumerate() {
        let n = i + 1;
        if !b.freq_hz.is_finite() || b.freq_hz <= 0.0 || b.freq_hz >= nyquist {
            return Err(format!(
                "graphic_eq 第 {n} 段：freq_hz 必须落在 (0, {nyquist}) 之间，收到 {}",
                b.freq_hz
            ));
        }
        if !b.gain_db.is_finite() || b.gain_db.abs() > MAX_GAIN_DB {
            return Err(format!(
                "graphic_eq 第 {n} 段：gain_db 必须是 ±{MAX_GAIN_DB} dB 内的有限值，收到 {}",
                b.gain_db
            ));
        }
        if i > 0 && b.freq_hz <= bands[i - 1].freq_hz {
            return Err(format!(
                "graphic_eq 第 {n} 段：频点必须严格升序（前一段 {}，本段 {}）",
                bands[i - 1].freq_hz, b.freq_hz
            ));
        }
    }
    let ln2 = std::f64::consts::LN_2;
    let mut out = Vec::with_capacity(bands.len());
    for (i, b) in bands.iter().enumerate() {
        let lo = if i > 0 { (b.freq_hz / bands[i - 1].freq_hz).log2() } else { 0.0 };
        let hi = if i + 1 < bands.len() { (bands[i + 1].freq_hz / b.freq_hz).log2() } else { 0.0 };
        let bw = match (i > 0, i + 1 < bands.len()) {
            (true, true) => (lo + hi) / 2.0,
            (false, true) => hi,
            (true, false) => lo,
            (false, false) => 1.0,
        }
        .max(0.05); // 极密频点 / 单点的下限，免得 sinh(0)=0 把 Q 变成无穷
        let q = 1.0 / (2.0 * (ln2 / 2.0 * bw).sinh());
        out.push(Filter {
            kind: Kind::Peaking,
            freq_hz: b.freq_hz,
            gain_db: b.gain_db,
            q,
        });
    }
    Ok(out)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFilter {
    kind: String,
    freq_hz: f64,
    gain_db: Option<f64>,
    q: Option<f64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48000.0;

    fn parse(json: &str) -> Result<ChainConfig, String> {
        ChainConfig::from_json(json, FS)
    }

    #[test]
    fn parses_a_typical_chain_and_fills_defaults() {
        let cfg = parse(
            r#"{
                "preamp_db": -6.0,
                "filters": [
                    { "kind": "peaking", "freq_hz": 105, "gain_db": 4.5, "q": 1.4 },
                    { "kind": "high_shelf", "freq_hz": 8000, "gain_db": -3 },
                    { "kind": "low_pass_1", "freq_hz": 18000 }
                ]
            }"#,
        )
        .unwrap();

        assert_eq!(cfg.preamp_db, -6.0);
        assert_eq!(cfg.len(), 3);

        assert_eq!(cfg.filters[0].kind, Kind::Peaking);
        assert_eq!(cfg.filters[0].freq_hz, 105.0);
        assert_eq!(cfg.filters[0].gain_db, 4.5);
        assert_eq!(cfg.filters[0].q, 1.4);

        // 没写 q ⇒ 巴特沃斯
        assert_eq!(cfg.filters[1].q, DEFAULT_Q);
        assert_eq!(cfg.filters[1].gain_db, -3.0);

        // 无增益的类型：gain 归一成 0，且**不需要**在 JSON 里写出来
        assert_eq!(cfg.filters[2].kind, Kind::LowPass1);
        assert_eq!(cfg.filters[2].gain_db, 0.0);
        assert_eq!(cfg.filters[2].q, DEFAULT_Q);
    }

    #[test]
    fn missing_optional_sections_mean_a_plain_passthrough() {
        // 空对象是合法的：没有任何滤波器 = 直通（preamp 0dB）
        let cfg = parse("{}").unwrap();
        assert!(cfg.is_empty());
        assert_eq!(cfg.preamp_db, 0.0);
        assert_eq!(cfg, ChainConfig::default());
    }

    #[test]
    fn rejects_unknown_fields() {
        // 顶层拼错
        let e = parse(r#"{ "pre_amp_db": -6 }"#).unwrap_err();
        assert!(e.contains("pre_amp_db"), "错误里要点出拼错的字段名：{e}");

        // 段内拼错（`frequency` 而不是 `freq_hz`）—— 这类错最容易被静默吃掉
        let e = parse(r#"{ "filters": [{ "kind": "peaking", "frequency": 100, "gain_db": 3 }] }"#)
            .unwrap_err();
        assert!(e.contains("frequency") || e.contains("freq_hz"), "收到：{e}");
    }

    #[test]
    fn rejects_a_kind_that_needs_gain_without_it() {
        let e = parse(r#"{ "filters": [{ "kind": "peaking", "freq_hz": 100, "q": 1 }] }"#)
            .unwrap_err();
        assert!(e.contains("第 1 段"), "要指出是第几段：{e}");
        assert!(e.contains("gain_db"), "要指出缺的是哪个字段：{e}");
    }

    #[test]
    fn rejects_gain_on_a_kind_that_has_none() {
        // 这是「静默忽略」最容易害人的一处：用户以为那个增益生效了
        let e = parse(r#"{ "filters": [{ "kind": "high_pass", "freq_hz": 80, "gain_db": 6 }] }"#)
            .unwrap_err();
        assert!(e.contains("第 1 段"), "{e}");
        assert!(e.contains("删掉 gain_db"), "要明确说该删掉：{e}");
    }

    #[test]
    fn gain_limit_is_inclusive_and_only_for_gain_kinds() {
        // 边界 ±30 必须放行（限制是「不得超过」）
        for g in ["30", "-30", "0"] {
            parse(&format!(
                r#"{{ "filters": [{{ "kind": "low_shelf", "freq_hz": 200, "gain_db": {g} }}] }}"#
            ))
            .unwrap_or_else(|e| panic!("gain_db = {g} 应当合法：{e}"));
        }
        // 越界一点点就拒
        let e = parse(r#"{ "filters": [{ "kind": "low_shelf", "freq_hz": 200, "gain_db": 30.001 }] }"#)
            .unwrap_err();
        assert!(e.contains("±30"), "{e}");
        // 不带增益的类型不受这条影响（它连 gain_db 都不许写）
        parse(r#"{ "filters": [{ "kind": "notch", "freq_hz": 50 }] }"#).unwrap();
    }

    #[test]
    fn rejects_frequencies_outside_the_audio_band() {
        for bad in ["0", "-100", "24000", "99999"] {
            let e = parse(&format!(
                r#"{{ "filters": [{{ "kind": "notch", "freq_hz": {bad} }}] }}"#
            ))
            .unwrap_err();
            assert!(e.contains("freq_hz"), "freq_hz = {bad} 应当被拒：{e}");
        }
        // 紧贴 Nyquist 的下方仍然合法（22050 在 44.1kHz 下正好是 Nyquist，必须拒）
        parse(r#"{ "filters": [{ "kind": "notch", "freq_hz": 23999 }] }"#).unwrap();
        assert!(ChainConfig::from_json(
            r#"{ "filters": [{ "kind": "notch", "freq_hz": 22050 }] }"#,
            44100.0
        )
        .is_err());
    }

    #[test]
    fn rejects_q_where_it_is_useless_or_illegal() {
        // 一阶没有 Q
        let e = parse(r#"{ "filters": [{ "kind": "high_pass_1", "freq_hz": 120, "q": 0.7 }] }"#)
            .unwrap_err();
        assert!(e.contains("没有 Q"), "{e}");
        // 二阶的 Q 必须为正
        for bad in ["0", "-1"] {
            let e = parse(&format!(
                r#"{{ "filters": [{{ "kind": "band_pass", "freq_hz": 1000, "q": {bad} }}] }}"#
            ))
            .unwrap_err();
            assert!(e.contains("Q 必须"), "q = {bad} 应当被拒：{e}");
        }
    }

    #[test]
    fn rejects_an_unknown_kind_and_lists_the_valid_ones() {
        let e = parse(r#"{ "filters": [{ "kind": "peak", "freq_hz": 100, "gain_db": 3 }] }"#)
            .unwrap_err();
        assert!(e.contains("peak"), "{e}");
        // 可用取值要列出来，否则用户只能去翻文档
        for k in ["peaking", "low_shelf", "high_shelf", "all_pass"] {
            assert!(e.contains(k), "错误里应列出 {k}：{e}");
        }
        // 全部类型都真的能解析（两边名单只此一份）
        for k in Kind::ALL {
            let json = format!(
                r#"{{ "filters": [{{ "kind": "{}", "freq_hz": 1000, "gain_db": 0 }}] }}"#,
                k.name()
            );
            let r = parse(&json);
            if k.uses_gain() {
                r.unwrap_or_else(|e| panic!("{} 应当合法：{e}", k.name()));
            } else {
                // 不带增益的类型带了 gain_db ⇒ 必须报错（这条已单独测过，这里只确认「不是因为 unknown kind」）
                assert!(r.unwrap_err().contains("删掉 gain_db"), "{}", k.name());
            }
        }
    }

    #[test]
    fn the_error_names_which_filter_is_broken() {
        // 第二段才坏：报错必须是「第 2 段」，否则长配置里没法定位
        let e = parse(
            r#"{
                "filters": [
                    { "kind": "peaking", "freq_hz": 100, "gain_db": 3 },
                    { "kind": "peaking", "freq_hz": 200, "gain_db": 999 }
                ]
            }"#,
        )
        .unwrap_err();
        assert!(e.contains("第 2 段"), "{e}");
    }

    #[test]
    fn rejects_broken_json_and_impossible_sample_rate() {
        assert!(parse("{ not json").unwrap_err().contains("解析失败"));
        assert!(ChainConfig::from_json("{}", 0.0).is_err());
        assert!(ChainConfig::from_json("{}", f64::NAN).is_err());
    }

    #[test]
    fn a_utf8_bom_is_tolerated() {
        // 记事本 / PowerShell `Set-Content -Encoding UTF8` 都会加 BOM。
        // 不加这一步的话，一个**看起来完全正常**的配置文件会报
        // 「expected value at line 1 column 1」，把用户引向完全错误的方向。
        let with_bom = "\u{feff}{ \"preamp_db\": -3 }";
        assert_eq!(parse(with_bom).unwrap().preamp_db, -3.0);
        // 带 BOM 且内容也不合法的，仍然要报错（BOM 只是被容忍，不是被忽略一切）
        assert!(parse("\u{feff}{ \"pre_amp_db\": -3 }").is_err());
    }

    #[test]
    fn rejects_a_preamp_that_is_not_finite_or_is_absurd() {
        assert!(parse(r#"{ "preamp_db": 60.001 }"#).is_err());
        assert!(parse(r#"{ "preamp_db": -60.0 }"#).is_ok());
        // 合法范围内的负 preamp 是主要用法（给滤波器腾余量）
        let cfg = parse(r#"{ "preamp_db": -4.5 }"#).unwrap();
        assert_eq!(cfg.preamp_db, -4.5);
    }

    // ── GraphicEQ（2026-10-03，参照 EqualizerAPO）────────────────────

    #[test]
    fn graphic_eq_expands_into_peaking_bands_with_derived_q() {
        // **非等距**频点：Q 必须跟着间距变（不是拍一个常数）。
        let cfg = parse(
            r#"{
                "graphic_eq": [
                    { "freq_hz": 100,  "gain_db": 6 },
                    { "freq_hz": 200,  "gain_db": -3 },
                    { "freq_hz": 1600, "gain_db": 0 }
                ]
            }"#,
        )
        .unwrap();
        assert_eq!(cfg.len(), 3, "三段 graphic_eq 应展开成三段 peaking");
        for f in &cfg.filters {
            assert_eq!(f.kind, Kind::Peaking);
            assert!(f.q > 0.0 && f.q.is_finite(), "Q 必须为正有限值，收到 {}", f.q);
        }
        assert_eq!(cfg.filters[0].gain_db, 6.0);
        assert_eq!(cfg.filters[1].gain_db, -3.0);
        assert!((cfg.filters[0].q - cfg.filters[1].q).abs() > 1e-6, "Q 应随间距变化");

        // **等距 1 倍频程**时 Q 必须落在 RBJ 的闭式解上：Q = 1 / (2·sinh(ln2/2 · 1))。
        let uni = parse(
            r#"{ "graphic_eq": [ { "freq_hz": 1000, "gain_db": 0 }, { "freq_hz": 2000, "gain_db": 0 }, { "freq_hz": 4000, "gain_db": 0 } ] }"#,
        )
        .unwrap();
        let expect = 1.0 / (2.0 * (std::f64::consts::LN_2 / 2.0).sinh());
        assert!(
            (uni.filters[1].q - expect).abs() < 1e-12,
            "1 倍频程的 Q 应为 {expect}，收到 {}",
            uni.filters[1].q
        );
    }

    #[test]
    fn graphic_eq_all_zero_is_a_passthrough() {
        // 全 0 增益的 graphic_eq = 一条 0dB 的链（peaking 的 0dB 就是直通）
        let cfg = parse(
            r#"{ "graphic_eq": [ { "freq_hz": 100, "gain_db": 0 }, { "freq_hz": 1000, "gain_db": 0 } ] }"#,
        )
        .unwrap();
        let chain = crate::chain::Chain::build(&cfg, FS).unwrap();
        for f in [20.0, 100.0, 1000.0, 5000.0, 15000.0] {
            assert!(chain.response_db(f, FS).abs() < 1e-9, "@{f}Hz 应为 0dB");
        }
    }

    #[test]
    fn graphic_eq_can_mix_with_ordinary_filters() {
        let cfg = parse(
            r#"{
                "preamp_db": -2,
                "filters": [ { "kind": "high_pass_1", "freq_hz": 30 } ],
                "graphic_eq": [ { "freq_hz": 1000, "gain_db": 4 } ]
            }"#,
        )
        .unwrap();
        assert_eq!(cfg.len(), 2, "普通段在前、graphic_eq 展开段在后");
        assert_eq!(cfg.filters[0].kind, Kind::HighPass1);
        assert_eq!(cfg.filters[1].kind, Kind::Peaking);
    }

    #[test]
    fn graphic_eq_rejects_unsorted_out_of_band_or_absurd_bands() {
        // 必须严格升序
        let e = parse(
            r#"{ "graphic_eq": [ { "freq_hz": 1000, "gain_db": 3 }, { "freq_hz": 100, "gain_db": 3 } ] }"#,
        )
        .unwrap_err();
        assert!(e.contains("升序"), "{e}");
        // 频点越界（含 == Nyquist）
        let e = parse(r#"{ "graphic_eq": [ { "freq_hz": 24000, "gain_db": 3 } ] }"#).unwrap_err();
        assert!(e.contains("freq_hz"), "{e}");
        // 增益越界
        let e = parse(r#"{ "graphic_eq": [ { "freq_hz": 1000, "gain_db": 99 } ] }"#).unwrap_err();
        assert!(e.contains("gain_db"), "{e}");
        // 段内拼错字段（被 deny_unknown_fields 挡下，不静默忽略）
        assert!(parse(r#"{ "graphic_eq": [ { "freq": 1000, "gain_db": 3 } ] }"#).is_err());
    }

    // ── 延迟与声道复制（2026-10-03）──────────────────────────────────

    #[test]
    fn parses_delay_and_channel_copy() {
        let cfg = parse(
            r#"{ "delay_ms": 1.5, "channel_copy": [ { "from": 0, "to": 1 }, { "from": 1, "to": 0 } ] }"#,
        )
        .unwrap();
        assert_eq!(cfg.delay_ms, 1.5);
        assert_eq!(cfg.channel_copy, vec![(0usize, 1usize), (1, 0)]);
        // 不写就是 0 / 空（老配置完全不受影响）
        let plain = parse("{}").unwrap();
        assert_eq!(plain.delay_ms, 0.0);
        assert!(plain.channel_copy.is_empty());
    }

    #[test]
    fn rejects_an_out_of_range_delay() {
        for bad in ["-1", "5000.001"] {
            let e = parse(&format!(r#"{{ "delay_ms": {bad} }}"#)).unwrap_err();
            assert!(e.contains("delay_ms"), "delay_ms = {bad} 应被拒：{e}");
        }
        parse(r#"{ "delay_ms": 5000 }"#).unwrap();
    }

    #[test]
    fn rejects_a_misspelled_channel_copy_field() {
        // deny_unknown_fields：`target` 拼错必须报错，不能静默当成「没有复制」
        assert!(parse(r#"{ "channel_copy": [ { "from": 0, "target": 1 } ] }"#).is_err());
    }

    // ── 卷积（IR 路径，2026-10-03）──────────────────────────────────

    #[test]
    fn parses_and_trims_the_convolution_path() {
        // 两端空白必须去掉（Windows 上被引号包住的路径很常见）
        let cfg = parse(r#"{ "convolution": "  C:\\ir\\room.wav  " }"#).unwrap();
        assert_eq!(cfg.convolution.as_deref(), Some("C:\\ir\\room.wav"));
        // 不写就是 None —— 老配置完全不受影响
        assert_eq!(parse("{}").unwrap().convolution, None);
    }

    #[test]
    fn rejects_an_empty_convolution_path() {
        // 空串 / 全空白都必须报错：静默当成「没有卷积」会让用户以为那条 IR 生效了
        for bad in ["", "   "] {
            let e = parse(&format!(r#"{{ "convolution": "{bad}" }}"#)).unwrap_err();
            assert!(e.contains("convolution"), "空路径应当被拒：{e}");
        }
        // deny_unknown_fields：拼错字段名不能被静默忽略
        assert!(parse(r#"{ "convolve": "a.wav" }"#).is_err());
    }

    // ── 条件段 If / Else（2026-10-03）────────────────────────────────

    #[test]
    fn parses_if_else_blocks() {
        let cfg = parse(
            r#"{
                "if_else": [
                    { "channel": 0, "then": [ { "kind": "peaking", "freq_hz": 1000, "gain_db": 3 } ] },
                    { "channel": 1, "then": [],
                      "else": [ { "kind": "high_shelf", "freq_hz": 8000, "gain_db": -3 } ] }
                ]
            }"#,
        )
        .unwrap();
        assert_eq!(cfg.cond_blocks.len(), 2);
        assert_eq!(cfg.cond_blocks[0].channel, 0);
        assert_eq!(cfg.cond_blocks[0].then.len(), 1);
        assert!(cfg.cond_blocks[0].else_filters.is_empty());
        assert!(cfg.cond_blocks[1].then.is_empty());
        assert_eq!(cfg.cond_blocks[1].else_filters.len(), 1);
        assert_eq!(cfg.cond_blocks[1].else_filters[0].gain_db, -3.0);
        // 不写就是空 —— 老配置完全不受影响
        assert!(parse("{}").unwrap().cond_blocks.is_empty());
    }

    #[test]
    fn rejects_if_else_blocks_that_do_nothing_or_are_misspelled() {
        // then 与 else 都空 ⇒ 一段摆设，报错（不许静默存在）
        let e = parse(r#"{ "if_else": [ { "channel": 0, "then": [] } ] }"#).unwrap_err();
        assert!(e.contains("if_else"), "{e}");
        // 块里的滤波器走**同一套**校验，且报错要点出是哪一块的哪一边
        let e = parse(
            r#"{ "if_else": [ { "channel": 0, "then": [ { "kind": "peaking", "freq_hz": 1000, "gain_db": 999 } ] } ] }"#,
        )
        .unwrap_err();
        assert!(e.contains("if_else") && e.contains("then"), "{e}");
        // 段内拼错字段（deny_unknown_fields）与缺 then 都必须报错
        assert!(parse(r#"{ "if_else": [ { "channel": 0, "than": [] } ] }"#).is_err());
        assert!(parse(r#"{ "if_else": [ { "channel": 0, "else": [] } ] }"#).is_err());
    }

    // ── 立体声 / 通道微调（Phase 2，Batch 1A）────────────────────────

    #[test]
    fn stereo_fields_default_to_neutral_values() {
        // 老配置不带任何新字段 ⇒ 必须是「直通」的一套缺省，且与 `Default` 一致。
        let cfg = parse("{}").unwrap();
        assert_eq!(cfg.balance, 0.0);
        assert_eq!(cfg.left_damping_db, 0.0);
        assert_eq!(cfg.right_damping_db, 0.0);
        assert_eq!(cfg.left_delay_us, 0.0);
        assert_eq!(cfg.right_delay_us, 0.0);
        assert_eq!(cfg.crossfeed_mode, CrossfeedMode::Off);
        assert_eq!(cfg.crossfeed_strength, 0.5);
        assert_eq!(cfg.stereo_width, 1.0);
        assert!(!cfg.auto_preamp);
        assert_eq!(cfg, ChainConfig::default(), "from_json 与 Default 不能分家");
    }

    #[test]
    fn parses_the_full_stereo_field_set() {
        let cfg = parse(
            r#"{
                "balance": -0.25,
                "left_damping_db": -3.5,
                "right_damping_db": -1.0,
                "left_delay_us": 120.0,
                "right_delay_us": 40.0,
                "crossfeed_mode": "jan_meier",
                "crossfeed_strength": 0.8,
                "stereo_width": 1.6,
                "auto_preamp": true
            }"#,
        )
        .unwrap();
        assert_eq!(cfg.balance, -0.25);
        assert_eq!(cfg.left_damping_db, -3.5);
        assert_eq!(cfg.right_damping_db, -1.0);
        assert_eq!(cfg.left_delay_us, 120.0);
        assert_eq!(cfg.right_delay_us, 40.0);
        assert_eq!(cfg.crossfeed_mode, CrossfeedMode::JanMeier);
        assert_eq!(cfg.crossfeed_strength, 0.8);
        assert_eq!(cfg.stereo_width, 1.6);
        assert!(cfg.auto_preamp);

        // 三种模式的名都在（`rename_all = "snake_case"`），且 Off 是缺省。
        for (json, want) in [
            ("\"off\"", CrossfeedMode::Off),
            ("\"jan_meier\"", CrossfeedMode::JanMeier),
            ("\"chu_moy\"", CrossfeedMode::ChuMoy),
        ] {
            let c = parse(&format!(r#"{{ "crossfeed_mode": {json} }}"#)).unwrap();
            assert_eq!(c.crossfeed_mode, want);
        }
    }

    #[test]
    fn stereo_field_ranges_are_inclusive_at_the_edges() {
        // 边界值必须放行（限制是「不得超过」，不是「必须小于」）。
        let ok = [
            ("balance", "-1.0"),
            ("balance", "1.0"),
            ("left_damping_db", "-30.0"),
            ("left_damping_db", "0.0"),
            ("right_damping_db", "-30.0"),
            ("right_damping_db", "0.0"),
            ("left_delay_us", "0.0"),
            ("left_delay_us", "50000.0"),
            ("right_delay_us", "0.0"),
            ("right_delay_us", "50000.0"),
            ("crossfeed_strength", "0.0"),
            ("crossfeed_strength", "1.0"),
            ("stereo_width", "0.0"),
            ("stereo_width", "2.0"),
        ];
        for (field, v) in ok {
            parse(&format!(r#"{{ "{field}": {v} }}"#))
                .unwrap_or_else(|e| panic!("{field} = {v} 应当合法：{e}"));
        }
    }

    #[test]
    fn stereo_fields_reject_out_of_range_values() {
        let bad = [
            ("balance", "-1.001"),
            ("balance", "1.001"),
            ("left_damping_db", "0.001"),
            ("left_damping_db", "-30.001"),
            ("right_damping_db", "3.0"),
            ("left_delay_us", "-0.001"),
            ("left_delay_us", "50000.001"),
            ("right_delay_us", "-1"),
            ("crossfeed_strength", "-0.1"),
            ("crossfeed_strength", "1.1"),
            ("stereo_width", "-0.5"),
            ("stereo_width", "2.001"),
        ];
        for (field, v) in bad {
            let e = parse(&format!(r#"{{ "{field}": {v} }}"#)).unwrap_err();
            assert!(
                e.contains(field),
                "{field} = {v} 应被拒且错误里要点出字段名，收到：{e}"
            );
        }
    }

    #[test]
    fn stereo_fields_reject_misspelled_names_and_bad_modes() {
        // deny_unknown_fields：拼错的字段不能被静默当成「没写」。
        assert!(parse(r#"{ "stereo_widht": 1.5 }"#).is_err());
        assert!(parse(r#"{ "crossfeed": "jan_meier" }"#).is_err());
        // 模式名非法要报错（不能静默落回 Off）。
        assert!(parse(r#"{ "crossfeed_mode": "meier" }"#).is_err());
        assert!(parse(r#"{ "crossfeed_mode": "JanMeier" }"#).is_err());
    }

    #[test]
    fn the_new_constants_match_the_validated_limits() {
        assert_eq!(MAX_DAMPING_DB, 30.0);
        assert_eq!(MAX_STEREO_DELAY_US, 50_000.0);
        assert_eq!(MAX_STEREO_WIDTH, 2.0);
        // 常量即上限：正好卡在常量上的值合法，越过一点就拒。
        parse(&format!(r#"{{ "left_delay_us": {MAX_STEREO_DELAY_US} }}"#)).unwrap();
        parse(&format!(r#"{{ "stereo_width": {MAX_STEREO_WIDTH} }}"#)).unwrap();
        parse(&format!(r#"{{ "left_damping_db": {} }}"#, -MAX_DAMPING_DB)).unwrap();
        assert!(parse(&format!(r#"{{ "left_delay_us": {} }}"#, MAX_STEREO_DELAY_US + 1.0)).is_err());
    }

    // ── 32 段 EQ 与新增 4 枚效果器 / 虚拟扬声器阵列 ──────────────────

    #[test]
    fn eq_accepts_up_to_thirty_two_bands_and_rejects_more() {
        let bands = |n: usize| -> String {
            let items: Vec<String> = (0..n)
                .map(|i| {
                    let freq = 40.0 * 1.15_f64.powi(i as i32);
                    format!(r#"{{ "kind": "peaking", "freq_hz": {freq:.3}, "gain_db": 1.0, "q": 2.0 }}"#)
                })
                .collect();
            format!(r#"{{ "filters": [{}] }}"#, items.join(","))
        };
        // 旧 16 段配置照旧合法。
        assert_eq!(parse(&bands(16)).unwrap().len(), 16);
        // 上限 32 段正好合法，越过一段就拒。
        assert_eq!(parse(&bands(MAX_EQ_BANDS)).unwrap().len(), MAX_EQ_BANDS);
        let err = parse(&bands(MAX_EQ_BANDS + 1)).unwrap_err();
        assert!(err.contains("32"), "错误里要说明上限：{err}");
    }

    #[test]
    fn new_effects_default_to_neutral_and_are_validated() {
        let cfg = parse("{}").unwrap();
        assert_eq!(cfg.limiter, LimiterConfig::default());
        assert!(!cfg.limiter.enabled);
        assert_eq!(cfg.limiter.ceiling_db, -0.5);
        assert_eq!(cfg.limiter.threshold_db, -12.0);
        assert_eq!(cfg.limiter.ratio, 4.0);
        assert_eq!(cfg.loudness.amount, 0.0);
        assert_eq!(cfg.tube_warmth.drive, 0.0);
        assert_eq!(cfg.sub_bass.cutoff_hz, 85.0);
        assert!(cfg.virtual_speakers.is_empty());

        // 缺字段用缺省值填充（向后兼容手写的稀疏配置）。
        let partial = parse(
            r#"{
                "limiter": { "enabled": true },
                "loudness": { "enabled": true, "amount": 0.5 },
                "tube_warmth": { "enabled": true, "drive": 0.4 },
                "sub_bass": { "enabled": true, "amount": 0.6, "cutoff_hz": 90 }
            }"#,
        )
        .unwrap();
        assert!(partial.limiter.enabled);
        assert_eq!(partial.limiter.ratio, 4.0);
        assert_eq!(partial.loudness.amount, 0.5);
        assert_eq!(partial.tube_warmth.drive, 0.4);
        assert_eq!(partial.sub_bass.cutoff_hz, 90.0);

        // 越界一律报错并点名字段。
        for (field, json) in [
            ("ceiling_db", r#"{ "limiter": { "ceiling_db": 3.0 } }"#),
            ("threshold_db", r#"{ "limiter": { "threshold_db": -80.0 } }"#),
            ("ratio", r#"{ "limiter": { "ratio": 0.5 } }"#),
            ("amount", r#"{ "loudness": { "amount": 1.5 } }"#),
            ("drive", r#"{ "tube_warmth": { "drive": -0.1 } }"#),
            ("cutoff_hz", r#"{ "sub_bass": { "cutoff_hz": 900.0 } }"#),
        ] {
            let e = parse(json).unwrap_err();
            assert!(e.contains(field), "{json} 应被拒且点出 {field}，收到：{e}");
        }
        // 拼错的字段不能静默忽略。
        assert!(parse(r#"{ "limiter": { "celing_db": -1.0 } }"#).is_err());
    }

    #[test]
    fn virtual_speakers_round_trip_and_reject_out_of_range_fields() {
        let cfg = parse(
            r#"{
                "virtual_speakers": [
                    { "id": "fl", "name": "Front Left", "role": "front",
                      "azimuth": -30, "elevation": 0, "distance": 1.0,
                      "feed": "FL", "gain_db": -2.5, "delay_ms": 0.3,
                      "mute": false, "solo": true }
                ]
            }"#,
        )
        .unwrap();
        assert_eq!(cfg.virtual_speakers.len(), 1);
        let s = &cfg.virtual_speakers[0];
        assert_eq!(s.id, "fl");
        assert_eq!(s.role, "front");
        assert_eq!(s.azimuth, -30.0);
        assert_eq!(s.feed, "FL");
        assert_eq!(s.gain_db, -2.5);
        assert_eq!(s.delay_ms, 0.3);
        assert!(s.solo && !s.mute);
        // 省略的字段走缺省值。
        let sparse = parse(r#"{ "virtual_speakers": [ { "id": "c" } ] }"#).unwrap();
        assert_eq!(sparse.virtual_speakers[0].distance, 1.0);
        assert_eq!(sparse.virtual_speakers[0].gain_db, 0.0);
        // 越界值必须拒绝。
        assert!(parse(r#"{ "virtual_speakers": [ { "azimuth": 400 } ] }"#).is_err());
        assert!(parse(r#"{ "virtual_speakers": [ { "elevation": 100 } ] }"#).is_err());
        assert!(parse(r#"{ "virtual_speakers": [ { "gain_db": 99 } ] }"#).is_err());
    }
}
