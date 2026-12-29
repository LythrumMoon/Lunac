use super::*;

/// 把当前链存成用户预设。
pub fn preset_save_json(root: &Path, name: &str, overwrite: bool) -> String {
    let name = name.trim();
    if name.is_empty() {
        return fail("预设名不能为空");
    }
    let mut cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    if let Err(e) = build_chain(root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    if let Err(e) = save_user_preset(
        &presets_dir(&shared_root(root)),
        &TuningPreset::snapshot(&cfg, name),
        overwrite,
    ) {
        return fail(e);
    }
    cfg.preset = name.to_string();
    match apply(root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

pub fn preset_delete_json(root: &Path, name: &str) -> String {
    let mut cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    if let Err(e) = delete_user_preset(&presets_dir(&shared_root(root)), name) {
        return fail(e);
    }
    if cfg.preset == name {
        cfg.preset = CUSTOM_PRESET.to_string();
    }
    match apply(root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

pub fn preset_rename_json(root: &Path, from: &str, to: &str) -> String {
    let to = to.trim();
    if to.is_empty() {
        return fail("预设名不能为空");
    }
    let mut cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    if let Err(e) = rename_user_preset(&presets_dir(&shared_root(root)), from, to) {
        return fail(e);
    }
    if cfg.preset == from {
        cfg.preset = to.to_string();
    }
    match apply(root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

/// 导入预设文件（**导入即应用**；同名覆盖）。
pub fn preset_import_json(root: &Path, path: &str) -> String {
    let preset = match read_preset_file(Path::new(path)) {
        Ok(preset) => preset,
        Err(e) => return fail(format!("导入失败：{e}")),
    };
    let cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    let candidate = TuningConfig::from_preset(&preset, cfg.enabled);
    if let Err(e) = build_chain(root, &candidate, VALIDATE_RATE) {
        return fail(e);
    }
    if let Err(e) = save_user_preset(&presets_dir(&shared_root(root)), &preset, true) {
        return fail(e);
    }
    match apply(root, candidate) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}

/// 导出当前链到预设文件。
pub fn preset_export_json(root: &Path, path: &str) -> String {
    let cfg = match current(root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    if let Err(e) = build_chain(root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    let name = if cfg.preset.is_empty() {
        CUSTOM_PRESET.to_string()
    } else {
        cfg.preset.clone()
    };
    let text = match serde_json::to_string_pretty(&TuningPreset::snapshot(&cfg, &name)) {
        Ok(text) => text,
        Err(e) => return fail(e.to_string()),
    };
    match crate::hot_config_cache::write_cached_string(Path::new(path), &text) {
        Ok(()) => ok(serde_json::json!({})),
        Err(e) => fail(format!("导出失败：{e}")),
    }
}

/// A / B 两槽各自有没有快照。
pub fn ab_state_json(root: &Path) -> String {
    ok(ab_state(&shared_root(root)))
}

/// 把当前链快照进 A / B 槽。
pub fn ab_save_json(root: &Path, slot: &str) -> String {
    let root = shared_root(root);
    let Some(path) = ab_slot_path(&root, slot) else {
        return fail(format!("ERR_BAD_SLOT：槽只能是 a / b（收到 {slot}）"));
    };
    let cfg = match current(&root) {
        Ok(cfg) => cfg,
        Err(e) => return fail(e),
    };
    if let Err(e) = build_chain(&root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    if let Some(dir) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(dir) {
            return fail(format!("建 tuning 目录失败：{e}"));
        }
    }
    let text = match serde_json::to_string_pretty(&cfg) {
        Ok(text) => text,
        Err(e) => return fail(e.to_string()),
    };
    if let Err(e) = crate::hot_config_cache::write_cached_string(&path, &text) {
        return fail(format!("写 {} 失败：{e}", path.display()));
    }
    ok(ab_state(&root))
}

/// 应用 A / B 槽的快照（经唯一写点 `apply`）。
pub fn ab_apply_json(root: &Path, slot: &str) -> String {
    let root = shared_root(root);
    let Some(path) = ab_slot_path(&root, slot) else {
        return fail(format!("ERR_BAD_SLOT：槽只能是 a / b（收到 {slot}）"));
    };
    let name = slot.trim().to_ascii_uppercase();
    let Some(text) = crate::hot_config_cache::read_cached_string(&path) else {
        return fail(format!("ERR_EMPTY_SLOT：{name} 槽还没有快照"));
    };
    let parsed: TuningConfig = match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
        Ok(cfg) => cfg,
        Err(e) => return fail(format!("ERR_BAD_SLOT_FILE：{name} 槽的快照读不出来（{e}）")),
    };
    let cfg = migrate_tuning(parsed);
    if let Err(e) = build_chain(&root, &cfg, VALIDATE_RATE) {
        return fail(e);
    }
    match apply(&root, cfg) {
        Ok(data) => ok(data),
        Err(e) => fail(e),
    }
}
