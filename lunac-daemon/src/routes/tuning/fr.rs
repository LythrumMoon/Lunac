//! 频率响应：耳机频响文件解析与 `fr-predict` 预测。

use super::*;

/// 把调音链当前状态里的滤波器压成引擎认识的 JSON（去掉 `on=false` 与面板专有字段）。
pub(super) fn chain_filters(data: &Value) -> Vec<Value> {
    let Some(items) = data.get("filters").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if !bool_at(item, &["on"]).unwrap_or(true) {
            continue;
        }
        let Some(kind) = string_at(item, &["kind"]) else {
            continue;
        };
        let Some(freq_hz) = number_at(item, &["freq_hz", "freqHz", "freq"]) else {
            continue;
        };
        let mut filter = Map::new();
        filter.insert("kind".into(), json!(kind));
        filter.insert("freq_hz".into(), json!(freq_hz));
        if let Some(gain_db) = number_at(item, &["gain_db", "gainDb", "gain"]) {
            filter.insert("gain_db".into(), json!(gain_db));
        }
        if let Some(q) = number_at(item, &["q"]) {
            filter.insert("q".into(), json!(q));
        }
        out.push(Value::Object(filter));
    }
    out
}

/// `POST /api/tuning/fr-predict`：耳机频响文件 + 当前 EQ 链 → 预测听到的偏差。
///
/// `eqDb` 是 DSP 链（可选带 preamp / bass / treble shelf）的合成响应，`headphoneDb`
/// 是耳机曲线在同一个 240 点对数频率轴上的插值，`predictedDb = headphoneDb + eqDb`。
pub(super) fn fr_predict(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let text = match string_at(&value, &["frText", "fr_text", "text", "content"]) {
        Some(text) if !text.trim().is_empty() => text,
        _ => {
            return Response::error(
                "400 Bad Request",
                "frText is required (raw AutoEQ / REW frequency-response text)",
            )
        }
    };
    let include_preamp =
        bool_at(&value, &["includePreamp", "include_preamp"]).unwrap_or(true);
    let include_shelves =
        bool_at(&value, &["includeShelves", "include_shelves"]).unwrap_or(true);

    let headphone = tuning_engine::measure::parse_headphone_fr_txt(&text);
    if headphone.is_empty() {
        return Response::error(
            "400 Bad Request",
            "frText contains no usable frequency-response rows",
        );
    }

    let data = match core_data(root) {
        Ok(data) => data,
        Err(error) => return Response::error("500 Internal Server Error", error),
    };
    let rate = data
        .get("response")
        .and_then(|response| response.get("sampleRate"))
        .and_then(Value::as_f64)
        .filter(|rate| rate.is_finite() && *rate > 0.0)
        .unwrap_or(DEFAULT_SAMPLE_RATE);

    let mut filters = chain_filters(&data);
    if include_shelves {
        let bass_db = data.get("bassDb").and_then(Value::as_f64).unwrap_or(0.0);
        if bass_db != 0.0 {
            filters.push(json!({ "kind": "low_shelf", "freq_hz": 120.0, "gain_db": bass_db }));
        }
        let treble_db = data.get("trebleDb").and_then(Value::as_f64).unwrap_or(0.0);
        if treble_db != 0.0 {
            filters.push(json!({
                "kind": "high_shelf", "freq_hz": 9_000.0, "gain_db": treble_db
            }));
        }
    }
    let preamp_db = if include_preamp {
        data.get("preampDb").and_then(Value::as_f64).unwrap_or(0.0)
    } else {
        0.0
    };
    let mut chain_config = Map::new();
    chain_config.insert("preamp_db".into(), json!(preamp_db));
    chain_config.insert("filters".into(), Value::Array(filters));
    if let Some(graphic_eq) = data
        .get("graphicEq")
        .and_then(Value::as_array)
        .filter(|bands| !bands.is_empty())
    {
        chain_config.insert("graphic_eq".into(), Value::Array(graphic_eq.clone()));
    }
    let chain_json = Value::Object(chain_config);
    let chain = match tuning_engine::config::ChainConfig::from_json(
        &chain_json.to_string(),
        rate,
    )
    .and_then(|config| tuning_engine::chain::Chain::build(&config, rate))
    {
        Ok(chain) => chain,
        Err(error) => {
            return Response::error(
                "500 Internal Server Error",
                format!("tuning chain is not buildable: {error}"),
            )
        }
    };

    let points_in = 240usize;
    let dsp_curve: Vec<(f32, f32)> = (0..points_in)
        .map(|index| {
            let freq = 20.0 * 1_000f64.powf(index as f64 / (points_in - 1) as f64);
            (freq as f32, chain.response_db(freq, rate) as f32)
        })
        .collect();
    let points: Vec<Value> = tuning_engine::measure::compute_predicted_curve(
        &dsp_curve,
        &headphone,
    )
    .into_iter()
    .map(|point| {
        json!({
            "freqHz": point.freq_hz,
            "headphoneDb": point.headphone_db,
            "eqDb": point.dsp_db,
            "predictedDb": point.combined_db,
        })
    })
    .collect();
    Response::ok(json!({ "ok": true, "points": points }))
}
