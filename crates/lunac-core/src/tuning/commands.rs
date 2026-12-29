use super::*;

// ── 对 Dart 的入口（JSON in/out，`{ok, error, data}`）─────────────────

pub(super) fn ok(data: serde_json::Value) -> String {
    serde_json::json!({ "ok": true, "error": "", "data": data }).to_string()
}

pub(super) fn fail(error: impl Into<String>) -> String {
    serde_json::json!({ "ok": false, "error": error.into(), "data": null }).to_string()
}

/// 读调音状态（含频响曲线）。
pub fn get_json(root: &Path) -> String {
    ok(dto(root))
}

/// 让**任意音频线程**（全局回环桥 / 播放源）把刚量到的电平写进共享状态。
///
/// 面板的 `meter_json` 只读这份快照；写方不推送、不等待，与播放源同一口径。
pub fn publish_meter(root: &Path, snapshot: tuning_engine::chain::MeterSnapshot) {
    shared(root).update_meter(snapshot);
}

/// 读实时电平表（Peak / RMS，线性与 dB 两种口径 + 削波计数 + 自动预增益的当前衰减）。
///
/// **没有音频线程在跑时是全零**：这份快照由播放源每 `METER_FRAME_INTERVAL` 帧写一次，
/// 面板据此判断「是真 0 还是还没开始放」。
pub fn meter_json(root: &Path) -> String {
    let meter = shared(root).meter_snapshot();
    ok(serde_json::json!({
        "peakL": meter.peak_l,
        "peakR": meter.peak_r,
        "rmsL": meter.rms_l,
        "rmsR": meter.rms_r,
        "peakDbL": meter.peak_db_l,
        "peakDbR": meter.peak_db_r,
        "rmsDbL": meter.rms_db_l,
        "rmsDbR": meter.rms_db_r,
        "clippedSamples": meter.clipped_samples,
        "autoPreampReductionDb": meter.auto_preamp_reduction_db,
    }))
}

/// 导入 Equalizer APO 的 `.txt`（AutoEQ 的产物格式）：**导入即应用**。
///
/// 只覆盖 EAPO 能表达的那几项（`preamp_db` / `filters` / `delay_ms`），并把
/// `graphic_eq` 清空 —— 解析期已经把 `GraphicEQ:` 展开成普通的 peaking 段，
/// 旧的那份图形 EQ 再留着就会**叠加两遍**。
pub fn eapo_import_json(root: &Path, text: &str) -> String {
    let parsed = match tuning_engine::eapo::parse_eapo_txt(text, EAPO_RATE) {
        Ok(parsed) => parsed,
        Err(e) => return fail(format!("EAPO 文本解析失败：{e}")),
    };
    let mut cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    cfg.preset = CUSTOM_PRESET.to_string();
    cfg.preamp_db = parsed.preamp_db;
    cfg.filters = parsed
        .filters
        .iter()
        .map(|filter| TuningFilter {
            kind: filter.kind.name().to_string(),
            freq_hz: filter.freq_hz,
            gain_db: if filter.kind.uses_gain() {
                Some(filter.gain_db)
            } else {
                None
            },
            q: if filter.kind.order() == 2 {
                Some(filter.q)
            } else {
                None
            },
            on: true,
        })
        .collect();
    cfg.graphic_eq = Vec::new();
    cfg.delay_ms = parsed.delay_ms;
    // 校验走唯一入口（EAPO 那边已经校验过一遍，这里再兜一次落盘前的那道闸）。
    if let Err(e) = build_chain(root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    match apply(root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

/// 把当前链导出成 Equalizer APO `.txt`。
///
/// 走的是「配置 → 引擎 JSON → `ChainConfig`」这条与播放**完全相同**的路，
/// 所以导出的就是用户正在听的那条链（`bass_db` / `treble_db` 已展开成 shelf）。
pub fn eapo_export_json(root: &Path) -> String {
    let cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    let parsed = match ChainConfig::from_json(&effective_json(root, &cfg), EAPO_RATE) {
        Ok(parsed) => parsed,
        Err(e) => return fail(e),
    };
    ok(serde_json::json!({
        "text": tuning_engine::eapo::format_eapo_txt(&parsed),
    }))
}

/// 只改总开关（不重置链）。
pub fn set_enabled_json(root: &Path, enabled: bool) -> String {
    match current(root) {
        Ok(mut cfg) => {
            cfg.enabled = enabled;
            match apply(root, cfg) {
                Ok(data) => ok(data),
                Err(e) => fail(e),
            }
        }
        Err(e) => fail(e),
    }
}

/// 整条链重置成某条预设（内置 / 用户预设都认），并设置 `enabled`（v1 `player_tuning_set`）。
pub fn set_preset_json(root: &Path, enabled: bool, preset: &str) -> String {
    let Some(found) = resolve_preset(root, preset) else {
        return fail(format!("ERR_BAD_PRESET：没有这个预设（{preset}）"));
    };
    let cfg = TuningConfig::from_preset(&found, enabled);
    if let Err(e) = build_chain(root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    match apply(root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

/// 把一条预设整条展开进来（`enabled` 不动）。
pub fn apply_preset_json(root: &Path, preset: &str) -> String {
    let Some(found) = resolve_preset(root, preset) else {
        return fail(format!("ERR_BAD_PRESET：没有这个预设（{preset}）"));
    };
    let mut cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    found.apply_to(&mut cfg);
    if let Err(e) = build_chain(root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    match apply(root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

/// 覆盖整条链（`enabled` 不动、`preset` 变 `custom`）。
///
/// 入参是 Dart 侧的 camelCase JSON：`{preampDb, bassDb?, trebleDb?, filters, graphicEq?,
/// delayMs?, channelCopy?, convolution?, ifElse?}`。
pub fn set_chain_json(root: &Path, payload: &str) -> String {
    let value: serde_json::Value = match serde_json::from_str(payload) {
        Ok(value) => value,
        Err(e) => return fail(format!("入参不是合法 JSON：{e}")),
    };
    let from_value = |key: &str| value.get(key).cloned().unwrap_or(serde_json::Value::Null);
    // `filters` 是**唯一**允许省略的段：省略 = 保留当前那段（回退优先用面板的 `bands`）。
    // 行为的唯一变化点在这里 —— 缺字段不再等于「把已有滤波器全清掉」。
    // 缺字段的补丁基线必须是**内存里**那份配置：`config/tuning.json` 可能因为中性值
    // 不落盘（如 `crossfeed_strength = 0.5`）而是旧的一份，拿它当基线会把刚设的值冲掉。
    let prev = shared(root).snapshot();
    let mut filters: Vec<TuningFilter> = match value.get("filters").or_else(|| value.get("bands")) {
        None | Some(serde_json::Value::Null) => prev.filters.clone(),
        Some(serde_json::Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                match TuningFilter::from_panel(item) {
                    Some(filter) => out.push(filter),
                    None => return fail(format!("filters 第 {index} 段形状不对：{item}")),
                }
            }
            out
        }
        Some(_) => return fail("filters 形状不对：必须是数组"),
    };
    // 段数裁剪安全上限 32 段（兼容旧 16 段配置）：超出的段丢弃并记日志，
    // 绝不把无限长的滤波器串送进实时内环。
    if filters.len() > MAX_EQ_BANDS {
        eprintln!(
            "[lunac-tuning] filters 收到 {} 段，超过安全上限 {MAX_EQ_BANDS} 段，已裁剪",
            filters.len()
        );
        filters.truncate(MAX_EQ_BANDS);
    }
    let graphic_eq = match from_value("graphicEq") {
        serde_json::Value::Null => Vec::new(),
        other => match serde_json::from_value::<Vec<serde_json::Value>>(other) {
            Ok(items) => items,
            Err(e) => return fail(format!("graphicEq 形状不对：{e}")),
        },
    };
    let channel_copy = match from_value("channelCopy") {
        serde_json::Value::Null => Vec::new(),
        other => match serde_json::from_value::<Vec<TuningCopy>>(other) {
            Ok(items) => items,
            Err(e) => return fail(format!("channelCopy 形状不对：{e}")),
        },
    };
    let if_else = match from_value("ifElse") {
        serde_json::Value::Null => Vec::new(),
        other => match serde_json::from_value::<Vec<TuningCondBlock>>(other) {
            Ok(items) => items,
            Err(e) => return fail(format!("ifElse 形状不对：{e}")),
        },
    };
    let mut cfg = prev;
    cfg.preset = CUSTOM_PRESET.to_string();
    cfg.preamp_db = value.get("preampDb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    cfg.bass_db = value.get("bassDb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    cfg.treble_db = value.get("trebleDb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    cfg.filters = filters;
    cfg.graphic_eq = graphic_eq;
    cfg.delay_ms = value.get("delayMs").and_then(|v| v.as_f64()).unwrap_or(0.0);
    cfg.channel_copy = channel_copy;
    cfg.convolution = value
        .get("convolution")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    cfg.if_else = if_else;
    // Phase 2：camelCase 与 snake_case 都认；两个都没给 ⇒ 保留当前值（局部补丁）。
    if let Err(e) = patch_phase2(&mut cfg, &value) {
        return fail(e);
    }
    if let Err(e) = build_chain(root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    match apply(root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}
