// ── Equalizer APO 的 `.txt` 配置（AutoEQ 的产物格式）── Phase 2 / Batch 1A
//
// 为什么这个模块必须存在：网络上能直接拿到的耳机校正方案，几乎全是 AutoEQ 生成的
// Equalizer APO 文本（`Preamp:` / `Filter N:` / `GraphicEQ:` / `Delay:`）。要让本引擎
// 吃上这批现成数据，就得把这套**行式文本**翻译成 `ChainConfig`；反过来，面板上改完
// 参数要能一键导出回同一个格式（用户仍想用 EAPO 时不必重填）。
//
// **校验口径与 `config.rs` 完全一致**（Nyquist、`MAX_GAIN_DB`、`MAX_PREAMP_DB`、正 Q）。
// 理由很简单：如果文本这边松一点，同一个「非法参数」就会绕过一道闸门进到 DSP 里；
// 而且用户会看到「JSON 报错、txt 不报错」这种分家，方向全错。
//
// **刻意不支持**：`Channel:` / `Copy:` / `If:` / `Convolution:` / `Include:` 等 EAPO
// 指令。它们要么需要设备上下文，要么会引入文件依赖 —— 与其「读一半静默丢掉另一半」，
// 不如**明确报错**（同 `config.rs` 的「写了用不上的字段一律报错」）。
// 需要这些能力时，正式入口仍是 JSON 配置。

use crate::biquad::Kind;
use crate::config::{
    ChainConfig, Filter, DEFAULT_Q, MAX_GAIN_DB, MAX_PREAMP_DB,
};

/// 解析 Equalizer APO 文本配置。
///
/// `sample_rate` 只用来判 Nyquist 与频率是否合法（与 `ChainConfig::from_json` 同一口径）。
pub fn parse_eapo_txt(text: &str, sample_rate: f64) -> Result<ChainConfig, String> {
    if !sample_rate.is_finite() || sample_rate <= 0.0 {
        return Err(format!("采样率非法：{sample_rate}"));
    }
    let nyquist = sample_rate / 2.0;

    // 结构上默认 = 直通：老配置（以及只写了 Preamp 的 AutoEQ 文件）不受任何影响。
    let mut cfg = ChainConfig::default();
    let mut saw_preamp = false;

    for (lineno, raw_line) in strip_bom(text).lines().enumerate() {
        let n = lineno + 1;
        // `#` 之后全是注释；行首 / 行尾空白一并去掉（AutoEQ 的输出里两种都存在）。
        let line = match raw_line.find('#') {
            Some(i) => &raw_line[..i],
            None => raw_line,
        }
        .trim();
        if line.is_empty() {
            continue;
        }

        let (key, rest) = split_key(line);
        match key.to_ascii_lowercase().as_str() {
            "preamp" => {
                if saw_preamp {
                    return Err(format!("第 {n} 行：Preamp 重复出现（前一条已生效）"));
                }
                let v = parse_preamp(rest).map_err(|e| format!("第 {n} 行：{e}"))?;
                if !v.is_finite() || v.abs() > MAX_PREAMP_DB {
                    return Err(format!(
                        "第 {n} 行：Preamp 必须是 ±{MAX_PREAMP_DB} dB 内的有限值，收到 {v}"
                    ));
                }
                cfg.preamp_db = v;
                saw_preamp = true;
            }
            "filter" => {
                let f = parse_filter(rest, nyquist).map_err(|e| format!("第 {n} 行：{e}"))?;
                // OFF 的段是**合法**的（AutoEQ 生成的模板里常见），只是不生效 —— 跳过而不是报错。
                if let Some(f) = f {
                    cfg.filters.push(f);
                }
            }
            "graphiceq" | "graphic eq" => {
                let mut bands = parse_graphic_eq(rest, nyquist)
                    .map_err(|e| format!("第 {n} 行：{e}"))?;
                cfg.filters.append(&mut bands);
            }
            "delay" => {
                let v = parse_delay_ms(rest).map_err(|e| format!("第 {n} 行：{e}"))?;
                cfg.delay_ms = v;
            }
            other => {
                return Err(format!(
                    "第 {n} 行：暂不支持的 EAPO 指令 {other:?}（支持 Preamp / Filter / GraphicEQ / Delay）"
                ))
            }
        }
    }

    Ok(cfg)
}

/// 把配置写成合法的 Equalizer APO `.txt`，且能被 `parse_eapo_txt` 无损读回。
///
/// 只写 engine 能表达的东西：preamp、滤波器、全局延迟。立体声微调（balance /
/// crossfeed / width / 单边延迟）EAPO 没有对应指令，**不写**也不报错 —— 那些参数
/// 本来就只在引擎这边生效。
///
/// **一处已知的单边有损**：EAPO 没有一阶滤波器原语（它的 `LP` / `HP` 就是二阶），
/// 所以 `LowPass1` / `HighPass1` 导出成 `LP` / `HP` 后，读回来会变成二阶。
/// 这是格式本身的限制，不是映射写错；`first_order_filters_widen_on_export` 那条测试
/// 把它**显式钉住**，免得哪天有人以为是 bug 去改。
pub fn format_eapo_txt(cfg: &ChainConfig) -> String {
    let mut out = String::new();
    out.push_str(&format!("Preamp: {} dB\n", fmt_num(cfg.preamp_db)));
    for (i, f) in cfg.filters.iter().enumerate() {
        out.push_str(&format!("Filter {}: ON {}\n", i + 1, format_filter_body(f)));
    }
    if cfg.delay_ms > 0.0 {
        out.push_str(&format!("Delay: {} ms\n", fmt_num(cfg.delay_ms)));
    }
    out
}

/// 一行滤波器的「类型 + 参数」部分（`PK Fc 105 Hz Gain 4.5 dB Q 1.4`）。
///
/// 单独成函数是为了一处「什么样的类型要写哪些字段」的判定 —— 与 `Filter::uses_gain`
/// / `order` 同一套口径，不另立一份名单。
fn format_filter_body(f: &Filter) -> String {
    let ty = match f.kind {
        Kind::Peaking => "PK",
        Kind::LowShelf => "LSC",
        Kind::HighShelf => "HSC",
        Kind::LowPass => "LPQ",
        Kind::HighPass => "HPQ",
        Kind::Notch => "NO",
        Kind::BandPass => "BP",
        Kind::AllPass => "AP",
        // 一阶类型 EAPO 用 `LP` / `HP`（不带 Q），这是它与二阶的唯一区别。
        Kind::LowPass1 => "LP",
        Kind::HighPass1 => "HP",
    };
    let mut s = format!("{ty} Fc {} Hz", fmt_num(f.freq_hz));
    if f.kind.uses_gain() {
        s.push_str(&format!(" Gain {} dB", fmt_num(f.gain_db)));
    }
    if f.kind.order() == 2 {
        s.push_str(&format!(" Q {}", fmt_num(f.q)));
    }
    s
}

/// 数字的最短可回读表示：整数就打整数（`48` 而不是 `48.0`），其余用 Rust 的最短往返
/// 浮点格式（`{}` 对 f64 保证 round-trip）。**不用 `{:.2}` 之类** —— 那会把 1.4333
/// 截成 1.43，写回再读回就不再是同一个滤波器了。
fn fmt_num(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

// ── 行解析的内部件 ──

/// 去掉 BOM（Windows 记事本 / PowerShell 写出来的文件带 BOM，见 `config::strip_bom`）。
fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

/// 把一行拆成「指令名」与「其余」。指令名到第一个 `:` 或空白为止，
/// 这样 `Preamp: -6 dB`、`Filter 1: ON PK ...`、`GraphicEQ: ...` 都适用。
fn split_key(line: &str) -> (&str, &str) {
    let cut = line
        .find(|c: char| c == ':' || c.is_whitespace())
        .unwrap_or(line.len());
    let key = &line[..cut];
    let rest = line[cut..].trim_start();
    (key, rest)
}

/// 取值 + 单位（`-6.0 dB` / `1200 Hz` / `1.5 ms`）。缺单位或单位不对都报错 ——
/// 单位是这套格式里唯一能防「Hz 当 kHz 填」的东西。
fn parse_value_unit(s: &str, want: &str) -> Result<f64, String> {
    let mut it = s.split_whitespace();
    let v = it.next().ok_or_else(|| format!("缺少数值：{s:?}"))?;
    let unit = it.next().unwrap_or("");
    if !unit.eq_ignore_ascii_case(want) {
        return Err(format!("单位应为 {want}，收到 {unit:?}（整段：{s:?}）"));
    }
    v.parse::<f64>()
        .map_err(|_| format!("数值无法解析：{v:?}"))
}

fn parse_preamp(rest: &str) -> Result<f64, String> {
    // `Preamp: -6 dB` 与 `Preamp: -6.0 dB` 都是常见写法。
    let body = rest.strip_prefix(':').unwrap_or(rest).trim();
    parse_value_unit(body, "dB")
}

fn parse_delay_ms(rest: &str) -> Result<f64, String> {
    let body = rest.strip_prefix(':').unwrap_or(rest).trim();
    let v = parse_value_unit(body, "ms")?;
    if !v.is_finite() || v < 0.0 || v > crate::config::MAX_DELAY_MS {
        return Err(format!(
            "Delay 必须是 0..={} ms 内的有限值，收到 {v}",
            crate::config::MAX_DELAY_MS
        ));
    }
    Ok(v)
}

/// 解析 `Filter N: ON|OFF <type> Fc <f> Hz [Gain <g> dB] [Q <q>]`。
///
/// 返回 `Ok(None)` 表示「这一行合法但不生效」（`OFF`），调用方直接跳过。
/// `N` 只用于报错定位，不参与排序 —— EAPO 的编号就是行序，跟着文件走最稳。
fn parse_filter(rest: &str, nyquist: f64) -> Result<Option<Filter>, String> {
    // `1: ON PK Fc ...` —— 编号后的 `:` 可能带空格，统一去掉再切词。
    let body = rest.trim_start();
    let body = match body.find(':') {
        Some(i) => {
            let (no, tail) = body.split_at(i);
            // 编号必须是整数；`Filter :` 这种空编号是写错了。
            if no.trim().parse::<u32>().is_err() {
                return Err(format!("Filter 编号应为整数，收到 {:?}", no.trim()));
            }
            tail[1..].trim()
        }
        None => return Err(format!("Filter 行缺编号（应为 `Filter N: ...`），收到 {rest:?}")),
    };

    let mut toks = body.split_whitespace();
    let onoff = toks.next().ok_or_else(|| "Filter 行缺 ON / OFF".to_string())?;
    let enabled = match onoff.to_ascii_uppercase().as_str() {
        "ON" => true,
        "OFF" => false,
        other => return Err(format!("Filter 行应为 ON 或 OFF，收到 {other:?}")),
    };

    let ty = toks
        .next()
        .ok_or_else(|| "Filter 行缺类型（如 PK / LSC / HP）".to_string())?;
    let kind = kind_from_eapo(ty)?;

    // `Fc` 是必备关键字；缺了它说明是别的语法（例如 `Filter 1: ON PK 100 3 1`），
    // 与其猜，不如报错并给出期望形态。
    expect_token(&mut toks, "fc")?;
    let freq_hz = take_value_unit(&mut toks, "Hz")?;
    if !freq_hz.is_finite() || freq_hz <= 0.0 || freq_hz >= nyquist {
        return Err(format!(
            "Fc 必须落在 (0, {nyquist}) 之间，收到 {freq_hz}"
        ));
    }

    // Gain / Q 均为「可能不写」，但出现时必须跟在各自的关键字后面。
    let mut gain_db = None;
    let mut q = None;
    while let Some(tok) = toks.next() {
        match tok.to_ascii_lowercase().as_str() {
            "gain" => {
                let g = take_value_unit(&mut toks, "dB")?;
                if !g.is_finite() || g.abs() > MAX_GAIN_DB {
                    return Err(format!(
                        "Gain 必须是 ±{MAX_GAIN_DB} dB 内的有限值，收到 {g}"
                    ));
                }
                gain_db = Some(g);
            }
            "q" => {
                let v = toks
                    .next()
                    .ok_or_else(|| "Q 后缺数值".to_string())?
                    .parse::<f64>()
                    .map_err(|_| "Q 的数值无法解析".to_string())?;
                q = Some(v);
            }
            other => {
                return Err(format!(
                    "意外的关键字 {other:?}（期望 Gain / Q，或行尾）"
                ))
            }
        }
    }

    // 与 `config::convert` 同一套策略校验：带增益的类型必须有 Gain、不带的不许有；
    // 一阶不许写 Q、二阶的 Q 必须为正。**不许静默忽略**。
    let gain_db = match (kind.uses_gain(), gain_db) {
        (true, None) => {
            return Err(format!("{} 这种类型必须给 Gain", kind.name()))
        }
        (false, Some(g)) => {
            return Err(format!(
                "{} 这种类型没有增益，请删掉 Gain（收到 {g}）",
                kind.name()
            ))
        }
        (true, Some(g)) => g,
        (false, None) => 0.0,
    };
    let q = match (kind.order() == 1, q) {
        (true, Some(v)) => {
            return Err(format!(
                "{} 是一阶滤波器，没有 Q，请删掉 Q（收到 {v}）",
                kind.name()
            ))
        }
        (_, None) => DEFAULT_Q,
        (false, Some(v)) => {
            if !v.is_finite() || v <= 0.0 {
                return Err(format!("Q 必须是正的有限值，收到 {v}"));
            }
            v
        }
    };

    if !enabled {
        return Ok(None);
    }
    Ok(Some(Filter {
        kind,
        freq_hz,
        gain_db,
        q,
    }))
}

/// EAPO 的类型串 -> `Kind`（大小写不敏感）。名单与 `Kind::ALL` 一一对应，
/// 但**名字不同**（EAPO 是 `PK` / `LSC` / `LPQ` 这套缩写），所以必须是独立的一张表。
fn kind_from_eapo(s: &str) -> Result<Kind, String> {
    let k = match s.to_ascii_uppercase().as_str() {
        "PK" => Kind::Peaking,
        "LSC" => Kind::LowShelf,
        "HSC" => Kind::HighShelf,
        // 二阶低通 / 高通：EAPO 里 `LP`/`HP` 是二阶、`LPQ`/`HPQ` 是带 Q 的二阶。
        // 本引擎的二阶低通用 `LPQ` 形式表达（因为它总带 Q），两种都收。
        "LP" | "LPQ" => Kind::LowPass,
        "HP" | "HPQ" => Kind::HighPass,
        "NO" => Kind::Notch,
        "BP" => Kind::BandPass,
        "AP" => Kind::AllPass,
        other => {
            return Err(format!(
                "未知的 EAPO 滤波器类型 {other:?}（支持 PK / LSC / HSC / LP / LPQ / HP / HPQ / NO / BP / AP）"
            ))
        }
    };
    Ok(k)
}

/// 消费一个必备关键字（大小写不敏感）。
fn expect_token<'a, I>(toks: &mut I, want: &str) -> Result<(), String>
where
    I: Iterator<Item = &'a str>,
{
    match toks.next() {
        Some(t) if t.eq_ignore_ascii_case(want) => Ok(()),
        Some(t) => Err(format!("期望关键字 {want}，收到 {t:?}")),
        None => Err(format!("缺少关键字 {want}")),
    }
}

/// 取「数值 + 单位」两个词（`1200 Hz`）。
fn take_value_unit<'a, I>(toks: &mut I, want: &str) -> Result<f64, String>
where
    I: Iterator<Item = &'a str>,
{
    let v = toks
        .next()
        .ok_or_else(|| format!("缺少数值（期望 `<值> {want}`）"))?;
    let unit = toks
        .next()
        .ok_or_else(|| format!("缺少单位 {want}（收到 {v:?} 后即行尾）"))?;
    if !unit.eq_ignore_ascii_case(want) {
        return Err(format!("单位应为 {want}，收到 {unit:?}"));
    }
    v.parse::<f64>()
        .map_err(|_| format!("数值无法解析：{v:?}"))
}

/// `GraphicEQ: 20 -3.5; 21 -4.1; ...` -> 一串 peaking 段。
///
/// Q 的推导与 `config::expand_graphic_eq` **同一套公式**（相邻频点的对数间距折算带宽，
/// 再按 RBJ 的 BW↔Q 关系换算），但这里格外注意一点：EAPO 的 GraphicEQ 频点常常
/// **不是严格升序的等距网格**（AutoEQ 用的是近似对数网格，手写文件更随意）。
/// 所以这里先按频率**稳定排序**，再算 Q —— 乱序会把带宽算成负数式的东西。
fn parse_graphic_eq(rest: &str, nyquist: f64) -> Result<Vec<Filter>, String> {
    let body = rest.strip_prefix(':').unwrap_or(rest).trim();
    let mut bands: Vec<(f64, f64)> = Vec::new();
    for chunk in body.split(';') {
        let chunk = chunk.trim();
        if chunk.is_empty() {
            continue;
        }
        let mut it = chunk.split_whitespace();
        let fs = it.next().unwrap_or("");
        let gs = it
            .next()
            .ok_or_else(|| format!("GraphicEQ 每段应为 `<频率> <增益>`，收到 {chunk:?}"))?;
        let f: f64 = fs
            .parse()
            .map_err(|_| format!("GraphicEQ 频率无法解析：{fs:?}"))?;
        let g: f64 = gs
            .parse()
            .map_err(|_| format!("GraphicEQ 增益无法解析：{gs:?}"))?;
        if !f.is_finite() || f <= 0.0 || f >= nyquist {
            return Err(format!("GraphicEQ 频率必须落在 (0, {nyquist}) 之间，收到 {f}"));
        }
        if !g.is_finite() || g.abs() > MAX_GAIN_DB {
            return Err(format!(
                "GraphicEQ 增益必须是 ±{MAX_GAIN_DB} dB 内的有限值，收到 {g}"
            ));
        }
        bands.push((f, g));
    }
    if bands.is_empty() {
        return Err("GraphicEQ 没有任何频点".to_string());
    }
    // 稳定排序：同频点重复时保持原顺序，且后面会被挡下（频点必须唯一，否则带宽无意义）。
    bands.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    for w in bands.windows(2) {
        if w[0].0 == w[1].0 {
            return Err(format!("GraphicEQ 有重复频点 {} Hz", w[0].0));
        }
    }

    let ln2 = std::f64::consts::LN_2;
    let mut out = Vec::with_capacity(bands.len());
    for i in 0..bands.len() {
        let (f, g) = bands[i];
        let lo = if i > 0 {
            (f / bands[i - 1].0).log2()
        } else {
            0.0
        };
        let hi = if i + 1 < bands.len() {
            (bands[i + 1].0 / f).log2()
        } else {
            0.0
        };
        let bw = match (i > 0, i + 1 < bands.len()) {
            (true, true) => (lo + hi) / 2.0,
            (false, true) => hi,
            (true, false) => lo,
            (false, false) => 1.0,
        }
        .max(0.05);
        let q = 1.0 / (2.0 * (ln2 / 2.0 * bw).sinh());
        out.push(Filter {
            kind: Kind::Peaking,
            freq_hz: f,
            gain_db: g,
            q,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        check_range, CrossfeedMode, MAX_DAMPING_DB, MAX_STEREO_DELAY_US, MAX_STEREO_WIDTH,
    };

    const FS: f64 = 48000.0;

    fn parse(t: &str) -> Result<ChainConfig, String> {
        parse_eapo_txt(t, FS)
    }

    // 一段真实 AutoEQ（Sennheiser HD 600 风格）产物：Preamp + 10 段 PK + 头注释。
    const AUTOEQ: &str = "\
# Generated by AutoEq
# Sennheiser HD 600
Preamp: -6.5 dB
Filter 1: ON PK Fc 105 Hz Gain 4.5 dB Q 0.71
Filter 2: ON PK Fc 1200 Hz Gain -2.1 dB Q 1.41
Filter 3: ON PK Fc 2600 Hz Gain 3.0 dB Q 2.00
Filter 4: ON LSC Fc 105 Hz Gain 2.0 dB Q 0.70
Filter 5: ON HSC Fc 10000 Hz Gain -3.5 dB Q 0.70
Filter 6: OFF PK Fc 3000 Hz Gain 9.0 dB Q 1.00
Filter 7: ON HP Fc 20 Hz Q 0.70
";

    #[test]
    fn parses_a_real_autoeq_file() {
        let cfg = parse(AUTOEQ).unwrap();
        assert!((cfg.preamp_db - (-6.5)).abs() < 1e-12);
        // 6 段 ON（第 6 段 OFF 被跳过）
        assert_eq!(cfg.len(), 6, "OFF 的那一段不应计入");
        assert_eq!(cfg.filters[0].kind, Kind::Peaking);
        assert_eq!(cfg.filters[0].freq_hz, 105.0);
        assert_eq!(cfg.filters[0].gain_db, 4.5);
        assert_eq!(cfg.filters[0].q, 0.71);
        assert_eq!(cfg.filters[1].gain_db, -2.1);
        assert_eq!(cfg.filters[3].kind, Kind::LowShelf);
        assert_eq!(cfg.filters[4].kind, Kind::HighShelf);
        // `ON HP Fc 20 Hz Q 0.70` 没写 Gain（高通本来就没有）
        assert_eq!(cfg.filters[5].kind, Kind::HighPass);
        assert_eq!(cfg.filters[5].freq_hz, 20.0);
        assert_eq!(cfg.filters[5].gain_db, 0.0);
        // 没写 Delay ⇒ 0
        assert_eq!(cfg.delay_ms, 0.0);
        // 立体声字段保持中性缺省（这批参数 EAPO 文本里没有）
        assert_eq!(cfg.stereo_width, 1.0);
        assert_eq!(cfg.crossfeed_mode, CrossfeedMode::Off);
    }

    #[test]
    fn skips_off_filters_and_tolerates_comments_bom_and_blank_lines() {
        let text = "\u{feff}# 头注释\r\n\r\nFilter 1: OFF PK Fc 100 Hz Gain 3 dB Q 1\r\n   # 中间注释\r\nFilter 2: ON PK Fc 200 Hz Gain -1 dB Q 1\r\n\r\n";
        let cfg = parse(text).unwrap();
        assert_eq!(cfg.len(), 1);
        assert_eq!(cfg.filters[0].freq_hz, 200.0);
        // 只有一个 OFF 的段也合法 ⇒ 直通
        assert!(parse("Filter 1: OFF PK Fc 100 Hz Gain 3 dB Q 1").unwrap().is_empty());
    }

    #[test]
    fn parses_all_supported_types_case_insensitively() {
        let text = "\
Filter 1: on pk Fc 100 Hz Gain 1 dB Q 1
Filter 2: On lsc Fc 100 Hz Gain 1 dB Q 1
Filter 3: ON hsc Fc 8000 Hz Gain 1 dB Q 1
Filter 4: ON LPQ Fc 18000 Hz Q 0.7
Filter 5: ON LP Fc 18000 Hz Q 0.7
Filter 6: ON HPQ Fc 30 Hz Q 0.7
Filter 7: ON HP Fc 30 Hz Q 0.7
Filter 8: ON NO Fc 1000 Hz Q 3
Filter 9: ON BP Fc 1000 Hz Q 3
Filter 10: ON AP Fc 1000 Hz Q 0.5
";
        let cfg = parse(text).unwrap();
        let kinds: Vec<Kind> = cfg.filters.iter().map(|f| f.kind).collect();
        assert_eq!(
            kinds,
            vec![
                Kind::Peaking,
                Kind::LowShelf,
                Kind::HighShelf,
                Kind::LowPass,
                Kind::LowPass,
                Kind::HighPass,
                Kind::HighPass,
                Kind::Notch,
                Kind::BandPass,
                Kind::AllPass,
            ]
        );
        // 不带增益的类型恒为 0
        for f in cfg.filters.iter().skip(3) {
            assert_eq!(f.gain_db, 0.0, "{:?} 不该有增益", f.kind);
        }
    }

    #[test]
    fn parses_graphic_eq_into_peaking_bands() {
        let cfg = parse("GraphicEQ: 100 5; 200 -3; 400 0").unwrap();
        assert_eq!(cfg.len(), 3);
        for f in &cfg.filters {
            assert_eq!(f.kind, Kind::Peaking);
            assert!(f.q > 0.0 && f.q.is_finite());
        }
        assert_eq!(cfg.filters[0].gain_db, 5.0);
        assert_eq!(cfg.filters[1].gain_db, -3.0);
        // 等距 1 倍频程的中点 Q 必须落在 RBJ 闭式解上
        let expect = 1.0 / (2.0 * (std::f64::consts::LN_2 / 2.0).sinh());
        assert!((cfg.filters[1].q - expect).abs() < 1e-12, "收到 {}", cfg.filters[1].q);

        // 乱序频点先排序再算 Q（不能把带宽算成负数式的东西）
        let sorted = parse("GraphicEQ: 400 0; 100 5; 200 -3").unwrap();
        assert_eq!(sorted.filters[0].freq_hz, 100.0);
        assert_eq!(sorted.filters[2].freq_hz, 400.0);
        assert!((sorted.filters[1].q - expect).abs() < 1e-12);
    }

    #[test]
    fn parses_delay_and_rejects_a_broken_one() {
        let cfg = parse("Delay: 12.5 ms").unwrap();
        assert_eq!(cfg.delay_ms, 12.5);
        assert!(parse("Delay: -1 ms").is_err());
        assert!(parse("Delay: 12.5").is_err(), "缺单位必须报错");
        assert!(parse("Delay: 12.5 us").is_err(), "单位写错必须报错");
    }

    #[test]
    fn rejects_what_it_cannot_honour() {
        // 不支持的指令：明确报错，不静默丢掉
        for bad in ["Channel: L", "Copy: L=R", "Convolution: room.wav", "Include: x.txt"] {
            let e = parse(bad).unwrap_err();
            assert!(e.contains("暂不支持"), "{bad} 应被拒：{e}");
        }
        // 频率越过 Nyquist
        let e = parse("Filter 1: ON PK Fc 24000 Hz Gain 3 dB Q 1").unwrap_err();
        assert!(e.contains("Fc"), "{e}");
        // 增益越界
        assert!(parse("Filter 1: ON PK Fc 100 Hz Gain 40 dB Q 1").is_err());
        // 带增益的类型缺 Gain
        assert!(parse("Filter 1: ON PK Fc 100 Hz Q 1").is_err());
        // 不带增益的类型写了 Gain
        let e = parse("Filter 1: ON NO Fc 100 Hz Gain 3 dB Q 1").unwrap_err();
        assert!(e.contains("没有增益"), "{e}");
        // Q 非正
        assert!(parse("Filter 1: ON PK Fc 100 Hz Gain 3 dB Q 0").is_err());
        // 类型未知 / ON OFF 写错 / 缺 Fc / 缺编号
        assert!(parse("Filter 1: ON XX Fc 100 Hz Gain 3 dB Q 1").is_err());
        assert!(parse("Filter 1: YES PK Fc 100 Hz Gain 3 dB Q 1").is_err());
        assert!(parse("Filter 1: ON PK 100 Hz Gain 3 dB Q 1").is_err());
        assert!(parse("Filter : ON PK Fc 100 Hz Gain 3 dB Q 1").is_err());
        // Preamp 越界
        assert!(parse("Preamp: 60.5 dB").is_err());
        // GraphicEQ 空表 / 越界 / 重复频点
        assert!(parse("GraphicEQ:").is_err());
        assert!(parse("GraphicEQ: 24000 3").is_err());
        assert!(parse("GraphicEQ: 100 3; 100 4").is_err());
        // 采样率非法
        assert!(parse_eapo_txt("", 0.0).is_err());
        assert!(parse_eapo_txt("", f64::NAN).is_err());
    }

    #[test]
    fn format_produces_text_that_parses_back_identically() {
        let cfg = parse(AUTOEQ).unwrap();
        let text = format_eapo_txt(&cfg);
        assert!(text.starts_with("Preamp: -6.5 dB\n"), "实际输出：\n{text}");
        assert!(text.contains("Filter 1: ON PK Fc 105 Hz Gain 4.5 dB Q 0.71"));
        assert!(!text.contains("Delay:"), "delay_ms = 0 不写 Delay 行");

        let back = parse(&text).unwrap();
        assert_eq!(back.preamp_db, cfg.preamp_db);
        assert_eq!(back.len(), cfg.len());
        for (a, b) in back.filters.iter().zip(&cfg.filters) {
            assert_eq!(a.kind, b.kind);
            assert_eq!(a.freq_hz, b.freq_hz);
            assert_eq!(a.gain_db, b.gain_db);
            assert_eq!(a.q, b.q);
        }
        // 再走一遍必须完全稳定（否则「导出再导出」会漂）
        assert_eq!(format_eapo_txt(&back), text);
    }

    #[test]
    fn format_round_trips_every_second_order_kind_and_a_nonzero_delay() {
        let mut cfg = ChainConfig::default();
        cfg.preamp_db = -3.0;
        cfg.delay_ms = 2.5;
        for k in Kind::ALL.into_iter().filter(|k| k.order() == 2) {
            cfg.filters.push(Filter {
                kind: k,
                freq_hz: 1000.0,
                gain_db: if k.uses_gain() { -2.5 } else { 0.0 },
                q: 1.5,
            });
        }
        let text = format_eapo_txt(&cfg);
        assert!(text.contains("Delay: 2.5 ms"), "实际输出：\n{text}");
        let back = parse(&text).unwrap();
        assert_eq!(back.delay_ms, 2.5);
        assert_eq!(back.len(), cfg.len());
        for (a, b) in back.filters.iter().zip(&cfg.filters) {
            assert_eq!(a.kind, b.kind);
            assert_eq!(a.gain_db, b.gain_db);
            assert_eq!(a.q, b.q);
        }
        assert_eq!(format_eapo_txt(&back), text, "导出必须幂等");
    }

    #[test]
    fn first_order_filters_widen_on_export() {
        // EAPO 没有一阶原语（`LP`/`HP` 就是二阶），所以一阶只能导出成二阶再读回二阶。
        // 这条把它**显式钉住**：是格式限制，不是映射写错。
        for (k, tag) in [(Kind::LowPass1, "LP"), (Kind::HighPass1, "HP")] {
            let mut cfg = ChainConfig::default();
            cfg.filters.push(Filter {
                kind: k,
                freq_hz: 1000.0,
                gain_db: 0.0,
                q: DEFAULT_Q,
            });
            let text = format_eapo_txt(&cfg);
            assert!(
                text.contains(&format!("Filter 1: ON {tag} Fc 1000 Hz\n")),
                "一阶不写 Q，实际输出：\n{text}"
            );
            let back = parse(&text).unwrap();
            assert_eq!(back.filters[0].kind.order(), 2, "读回是二阶");
            assert_eq!(back.filters[0].freq_hz, 1000.0);
            assert_eq!(back.filters[0].q, DEFAULT_Q, "EAPO 未写 Q 时取缺省 Q");
        }
    }

    #[test]
    fn an_empty_document_is_a_passthrough() {
        for doc in ["", "   \n\n", "# only a comment\n"] {
            let cfg = parse(doc).unwrap();
            assert_eq!(cfg, ChainConfig::default());
        }
        // 空配置写出来只有一行 Preamp（0 dB），读回去仍是直通
        let text = format_eapo_txt(&ChainConfig::default());
        assert_eq!(text, "Preamp: 0 dB\n");
        assert_eq!(parse(&text).unwrap(), ChainConfig::default());
    }

    #[test]
    fn the_constants_used_here_are_the_config_ones() {
        // eapo 的校验口径必须与 config 同源，这里把用到的常量钉死
        assert_eq!(MAX_GAIN_DB, 30.0);
        assert_eq!(MAX_PREAMP_DB, 60.0);
        assert_eq!(MAX_DAMPING_DB, 30.0);
        assert_eq!(MAX_STEREO_DELAY_US, 50_000.0);
        assert_eq!(MAX_STEREO_WIDTH, 2.0);
        // check_range 与这里共用（同一套报错口径）
        assert!(check_range("x", 1.0, 0.0, 1.0).is_ok());
        assert!(check_range("x", 1.1, 0.0, 1.0).is_err());
    }
}
