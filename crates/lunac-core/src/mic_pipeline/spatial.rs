// A1：空间音效配置面（预设 / HRIR 缓存扫描 / 校验写盘）。

use super::*;

use std::path::Path;

use serde_json::{json, Value};
use tuning_engine::spatial::{SpatialConfig, SpatialMode, SpatialVirtualizer, HrirPresetInfo};

// ═════════════════════════════════════════════════════════════════════
// A1：空间音效
// ═════════════════════════════════════════════════════════════════════

pub fn load_spatial(root: &Path) -> SpatialConfig {
    read_json(&spatial_path(root)).unwrap_or_default()
}

fn spatial_value(config: &SpatialConfig) -> Value {
    json!({
        "enabled": config.enabled,
        "mode": config.mode.as_str(),
        "presetId": config.preset_id,
        "preset_id": config.preset_id,
        "hrirPath": config.hrir_path,
        "hrir_path": config.hrir_path,
        "wetDry": config.wet_dry,
        "wet_dry": config.wet_dry,
    })
}

fn custom_hrir_presets(root: &Path) -> Vec<HrirPresetInfo> {
    let dir = hrir_dir(root);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let is_wav = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("wav"))
            .unwrap_or(false);
        if !is_wav {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("hrir")
            .to_string();
        out.push(HrirPresetInfo {
            id: format!("hrir:{}", stem.to_ascii_lowercase()),
            name: stem,
            builtin: false,
            taps: 0,
            description: "自定义 HRIR（来自 cache/hrir）".to_string(),
            path: Some(path.to_string_lossy().into_owned()),
        });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// `GET /api/tuning/spatial/presets` 的数据源。
pub fn spatial_presets(root: &Path) -> Value {
    let mut presets: Vec<HrirPresetInfo> = SpatialVirtualizer::builtin_presets();
    presets.extend(custom_hrir_presets(root));
    json!({
        "ok": true,
        "presets": presets,
        "modes": [SpatialMode::StereoVirtual.as_str(), SpatialMode::Native71.as_str()],
        "config": spatial_value(&load_spatial(root)),
        "hrirDir": hrir_dir(root).to_string_lossy(),
    })
}

/// `POST /api/tuning/spatial/config`。
pub fn set_spatial_config(root: &Path, body: &Value) -> Result<Value, String> {
    let mut config = load_spatial(root);
    if let Some(enabled) = get_bool(body, &["enabled"]) {
        config.enabled = enabled;
    }
    if let Some(raw) = get_str(body, &["mode"]) {
        config.mode = SpatialMode::parse(&raw)
            .ok_or_else(|| format!("未知空间模式：{raw}（可选 stereo_virtual / native_71）"))?;
    }
    if let Some(raw) = get_str(body, &["presetId", "preset_id"]) {
        if !raw.trim().is_empty() {
            config.preset_id = raw.trim().to_string();
            // 自定义 HRIR 只给 id 时，从 cache/hrir 扫描结果里补齐真实路径；
            // 切回内置预设则清掉旧路径，避免「预设已换、HRIR 还挂着」。
            if get_str(body, &["hrirPath", "hrir_path"]).is_none() {
                let custom = custom_hrir_presets(root)
                    .into_iter()
                    .find(|preset| preset.id == config.preset_id);
                config.hrir_path = if SpatialVirtualizer::has_builtin(&config.preset_id) {
                    None
                } else {
                    custom.and_then(|preset| preset.path)
                };
            }
        }
    }
    if let Some(raw) = get_str(body, &["hrirPath", "hrir_path"]) {
        let trimmed = raw.trim();
        config.hrir_path = if trimmed.is_empty() {
            None
        } else {
            let path = Path::new(trimmed);
            if !path.is_file() {
                return Err(format!("HRIR 文件不存在：{trimmed}"));
            }
            Some(trimmed.to_string())
        };
    }
    if let Some(wet) = get_f32(body, &["wetDry", "wet_dry"]) {
        if !(0.0..=1.0).contains(&wet) {
            return Err("wetDry 必须在 0.0–1.0 之间".to_string());
        }
        config.wet_dry = wet as f64;
    }

    // 真正构造一次虚拟器：HRIR 解析失败 / 采样率不支持在这里就拦住。
    SpatialVirtualizer::new(&config, 48_000.0)?;
    write_json(&spatial_path(root), &config)?;
    Ok(json!({ "ok": true, "config": spatial_value(&config) }))
}
