use super::*;

// ── 用户预设的读写 ────────────────────────────────────────────────────

pub(super) fn preset_file_name(name: &str) -> Option<String> {
    let mut cleaned = String::new();
    for ch in name.trim().chars() {
        if ch.is_alphanumeric() || matches!(ch, '-' | '_' | ' ' | '.' | '(' | ')') {
            cleaned.push(ch);
        } else {
            cleaned.push('_');
        }
    }
    let cleaned = cleaned.trim().trim_matches('.').trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(format!("{PRESET_FILE_PREFIX}{cleaned}.json"))
    }
}

pub(super) fn read_preset_file(path: &Path) -> Result<TuningPreset, String> {
    let text = crate::hot_config_cache::read_cached_string(path).ok_or_else(|| "读不了".to_string())?;
    let mut preset: TuningPreset = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("不是合法的预设 JSON：{e}"))?;
    if preset.name.trim().is_empty() {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        preset.name = stem
            .strip_prefix(PRESET_FILE_PREFIX)
            .unwrap_or(stem)
            .to_string();
    }
    if preset.name.trim().is_empty() {
        return Err("预设没有名字".to_string());
    }
    Ok(preset)
}

pub(super) fn list_user_presets(dir: &Path) -> Vec<TuningPreset> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        match read_preset_file(&path) {
            Ok(preset) => out.push(preset),
            Err(e) => eprintln!("[lunac-tuning] 预设 {} 读不了，已跳过（{e}）", path.display()),
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub(super) fn find_user_preset_path(dir: &Path, name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        if let Ok(preset) = read_preset_file(&path) {
            if preset.name == name {
                return Some(path);
            }
        }
    }
    None
}

pub(super) fn find_user_preset(dir: &Path, name: &str) -> Option<TuningPreset> {
    find_user_preset_path(dir, name).and_then(|path| read_preset_file(&path).ok())
}

pub(super) fn save_user_preset(dir: &Path, preset: &TuningPreset, overwrite: bool) -> Result<(), String> {
    if !overwrite && find_user_preset_path(dir, &preset.name).is_some() {
        return Err(format!(
            "ERR_PRESET_EXISTS：已经有一个叫「{}」的预设",
            preset.name
        ));
    }
    // `on` 缺省就是 `true`，平铺写出去只是给文件加噪声（读回来一模一样）。
    let mut preset = preset.clone();
    for filter in preset.filters.iter_mut() {
        if filter.on {
            filter.on = yes();
        }
    }
    let file = preset_file_name(&preset.name)
        .ok_or_else(|| format!("预设名「{}」里没有可用字符", preset.name))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("建预设目录失败：{e}"))?;
    let text = serde_json::to_string_pretty(&preset).map_err(|e| e.to_string())?;
    let path = dir.join(file);
    crate::hot_config_cache::write_cached_string(&path, &text)
        .map_err(|e| format!("写预设失败：{e}"))
}

pub(super) fn delete_user_preset(dir: &Path, name: &str) -> Result<(), String> {
    let path = find_user_preset_path(dir, name).ok_or_else(|| format!("没有叫「{name}」的预设"))?;
    std::fs::remove_file(&path).map_err(|e| format!("删预设失败：{e}"))?;
    crate::hot_config_cache::invalidate_cached_path(&path);
    Ok(())
}

pub(super) fn rename_user_preset(dir: &Path, from: &str, to: &str) -> Result<(), String> {
    let old = find_user_preset_path(dir, from).ok_or_else(|| format!("没有叫「{from}」的预设"))?;
    if find_user_preset_path(dir, to).is_some() {
        return Err(format!("ERR_PRESET_EXISTS：已经有一个叫「{to}」的预设"));
    }
    let mut preset = read_preset_file(&old)?;
    preset.name = to.to_string();
    save_user_preset(dir, &preset, true)?;
    if let Some(new_path) = find_user_preset_path(dir, to) {
        if new_path != old {
            let _ = std::fs::remove_file(&old);
            crate::hot_config_cache::invalidate_cached_path(&old);
        }
    }
    Ok(())
}

/// 内置优先，其次用户预设。
pub(super) fn resolve_preset(root: &Path, name: &str) -> Option<TuningPreset> {
    if let Some((preamp_db, filters)) = filters_from_preset(name) {
        return Some(TuningPreset {
            name: name.to_string(),
            preamp_db,
            filters,
            ..Default::default()
        });
    }
    find_user_preset(&presets_dir(root), name)
}

pub(super) fn ab_state(root: &Path) -> serde_json::Value {
    serde_json::json!({
        "a": ab_slot_path(root, "a").map(|p| p.is_file()).unwrap_or(false),
        "b": ab_slot_path(root, "b").map(|p| p.is_file()).unwrap_or(false),
    })
}
