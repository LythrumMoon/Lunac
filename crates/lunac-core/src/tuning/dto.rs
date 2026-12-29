use super::*;

// ── DTO ───────────────────────────────────────────────────────────────

/// 在**给定频点**上算当前链的合成响应（dB）。
///
/// 实时测量（`tuning_probe.rs`）用它把「实测」与「解析式」画在同一条频点上 ——
/// 两边各算一套频点会看不出该对齐哪儿。建不起链时给平线（与 `response_of` 同口径）。
pub fn reference_db(root: &Path, freqs: &[f64], rate: f64) -> Vec<f64> {
    let cfg = match shared(root).cfg.lock() {
        Ok(guard) => guard.clone(),
        Err(_) => TuningConfig::default(),
    };
    match build_chain(root, &cfg, rate) {
        Ok(chain) => freqs.iter().map(|f| chain.response_db(*f, rate)).collect(),
        Err(_) => vec![0.0; freqs.len()],
    }
}

pub(super) fn log_spaced_freqs(lo: f64, hi: f64, n: usize) -> Vec<f64> {
    let (l0, l1) = (lo.ln(), hi.ln());
    (0..n)
        .map(|i| (l0 + (l1 - l0) * i as f64 / (n - 1) as f64).exp())
        .collect()
}

/// 一条链的频响（20Hz–20kHz，240 点）。
pub(super) fn response_of(root: &Path, cfg: &TuningConfig, rate: f64) -> (Vec<f64>, Vec<f64>, Vec<Vec<f64>>) {
    let freqs = log_spaced_freqs(20.0, 20_000.0, RESPONSE_POINTS);
    match build_chain(root, cfg, rate) {
        Ok(chain) => {
            let db = freqs.iter().map(|f| chain.response_db(*f, rate)).collect();
            let cond_db = cfg
                .if_else
                .iter()
                .map(|block| {
                    freqs
                        .iter()
                        .map(|f| chain.response_db_for_channel(*f, rate, block.channel))
                        .collect()
                })
                .collect();
            (freqs, db, cond_db)
        }
        // 建不起链 ⇒ 画一条平线（`set` 那条路已经如实报过错）
        Err(_) => (freqs.clone(), vec![0.0; freqs.len()], Vec::new()),
    }
}

/// 面板可见的调音状态（字段名用 camelCase，与 v2 其它 DTO 一致）。
pub(super) fn dto(root: &Path) -> serde_json::Value {
    let shared = shared(root);
    let cfg = match shared.cfg.lock() {
        Ok(guard) => guard.clone(),
        Err(_) => TuningConfig::default(),
    };
    let rate = {
        let r = shared.last_rate.load(Ordering::Relaxed);
        if r == 0 {
            48_000.0
        } else {
            r as f64
        }
    };
    let (freqs, db, cond_db) = response_of(root, &cfg, rate);
    let kinds: Vec<serde_json::Value> = tuning_engine::biquad::Kind::ALL
        .iter()
        .map(|kind| {
            serde_json::json!({
                "name": kind.name(),
                "gain": kind.uses_gain(),
                "order": kind.order(),
            })
        })
        .collect();
    serde_json::json!({
        "enabled": cfg.enabled,
        "preset": cfg.preset,
        "presets": TUNING_PRESETS.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
        "userPresets": list_user_presets(&presets_dir(root)).into_iter().map(|p| p.name).collect::<Vec<_>>(),
        "kinds": kinds,
        "preampDb": cfg.preamp_db,
        "bassDb": cfg.bass_db,
        "trebleDb": cfg.treble_db,
        "filters": cfg.filters,
        "graphicEq": cfg.graphic_eq,
        "delayMs": cfg.delay_ms,
        "channelCopy": cfg.channel_copy,
        "convolution": cfg.convolution,
        "ifElse": cfg.if_else,
        "balance": cfg.balance,
        "leftDampingDb": cfg.left_damping_db,
        "rightDampingDb": cfg.right_damping_db,
        "leftDelayUs": cfg.left_delay_us,
        "rightDelayUs": cfg.right_delay_us,
        "crossfeedMode": cfg.crossfeed_mode,
        "crossfeedStrength": cfg.crossfeed_strength,
        "stereoWidth": cfg.stereo_width,
        "autoPreamp": cfg.auto_preamp,
        "limiter": {
            "enabled": cfg.limiter.enabled,
            "ceilingDb": cfg.limiter.ceiling_db,
            "thresholdDb": cfg.limiter.threshold_db,
            "ratio": cfg.limiter.ratio,
        },
        "loudness": {
            "enabled": cfg.loudness.enabled,
            "amount": cfg.loudness.amount,
        },
        "tubeWarmth": {
            "enabled": cfg.tube_warmth.enabled,
            "drive": cfg.tube_warmth.drive,
        },
        "subBass": {
            "enabled": cfg.sub_bass.enabled,
            "amount": cfg.sub_bass.amount,
            "cutoffHz": cfg.sub_bass.cutoff_hz,
        },
        "virtualSpeakers": cfg
            .virtual_speakers
            .iter()
            .map(|s| {
                serde_json::json!({
                    "id": s.id,
                    "name": s.name,
                    "role": s.role,
                    "azimuth": s.azimuth,
                    "elevation": s.elevation,
                    "distance": s.distance,
                    "feed": s.feed,
                    "gainDb": s.gain_db,
                    "delayMs": s.delay_ms,
                    "mute": s.mute,
                    "solo": s.solo,
                })
            })
            .collect::<Vec<_>>(),
        "channels": shared.last_channels.load(Ordering::Relaxed) as usize,
        "condDb": cond_db,
        "response": { "sampleRate": rate, "freqs": freqs, "db": db },
    })
}
