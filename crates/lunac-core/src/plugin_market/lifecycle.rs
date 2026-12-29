//! 安装后的生命周期：卸载、启用状态、本地安装与列表查询。

use super::*;

use std::fs;
use std::path::{Path, PathBuf};

/// 卸载插件：先停所有「正在用它」的东西，再删目录。
///
/// Bug 7：目录用 `resolve_plugin_dir` 定位（目录名可能 ≠ 清单 id），且**必须**先把
/// sidecar 进程、工具链构建、已开的插件窗口收掉 —— 否则 Windows 上文件被占用，删除
/// 要么失败要么留下半个目录。
pub fn uninstall(id: &str, plugins_root: &Path) -> Result<(), String> {
    let key = id.trim();
    if !is_safe_id(key) {
        return Err(format!("插件 id 非法：{id}"));
    }
    let dir = resolve_plugin_dir(plugins_root, key).ok_or_else(|| "插件不存在".to_string())?;
    let real_root = plugins_root
        .canonicalize()
        .map_err(|e| format!("插件目录不可用：{e}"))?;
    let real_dir = dir
        .canonicalize()
        .map_err(|e| format!("插件目录不可用：{e}"))?;
    if !real_dir.starts_with(&real_root) {
        return Err("插件目录不在插件根内，已拒绝删除".into());
    }
    // 清单里真正的 id 可能和目录名不同；两条都停一遍（幂等）。
    for target in [key.to_string(), real_dir.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()] {
        if target.is_empty() {
            continue;
        }
        let _ = crate::plugin_runtime::stop(&target);
        crate::plugin_toolchain::stop_running(&target);
        crate::plugin_host::close(&target);
    }
    if let Ok(text) = fs::read_to_string(real_dir.join(MANIFEST_FILE)) {
        if let Ok(m) = parse_manifest(&text) {
            if m.id != key {
                let _ = crate::plugin_runtime::stop(&m.id);
                crate::plugin_toolchain::stop_running(&m.id);
                crate::plugin_host::close(&m.id);
            }
        }
    }
    fs::remove_dir_all(&real_dir).map_err(|e| format!("删除失败：{e}"))?;
    // 卸载成功就清掉启用状态里的残留（下次装回来默认启用）。
    let mut state = read_enable_state(plugins_root);
    if state.remove(key).is_some() || state.remove(&real_dir.to_string_lossy().to_string()).is_some()
    {
        let _ = write_enable_state(plugins_root, &state);
    }
    Ok(())
}

// ── 启用 / 停用 + 本地安装 ───────────────────────────────────────

/// 启用状态的落盘文件：`<exe 根>/config/plugins/state.json`。
pub const STATE_FILE: &str = "state.json";

pub(super) fn state_path(plugins_root: &Path) -> PathBuf {
    crate::paths::plugins_config_dir(&exe_root_of(plugins_root)).join(STATE_FILE)
}

/// 读启用状态（`id -> enabled`）。坏文件当成空表（默认全部启用）。
pub(super) fn read_enable_state(plugins_root: &Path) -> std::collections::BTreeMap<String, bool> {
    fs::read_to_string(state_path(plugins_root))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub(super) fn write_enable_state(
    plugins_root: &Path,
    state: &std::collections::BTreeMap<String, bool>,
) -> Result<(), String> {
    let text = serde_json::to_string_pretty(state).map_err(|e| format!("序列化失败：{e}"))?;
    write_atomic(&state_path(plugins_root), text.as_bytes())
}

/// 插件是否启用（没记录 = 启用：装完就能用，符合插件作者预期）。
pub fn is_enabled(plugins_root: &Path, id: &str) -> bool {
    read_enable_state(plugins_root)
        .get(id.trim())
        .copied()
        .unwrap_or(true)
}

/// 启用 / 停用插件（幂等；只改状态，不动文件）。
pub fn set_enabled(id: &str, enabled: bool, plugins_root: &Path) -> Result<bool, String> {
    let key = id.trim();
    if !is_safe_id(key) {
        return Err(format!("插件 id 非法：{id}"));
    }
    if resolve_plugin_dir(plugins_root, key).is_none() {
        return Err(format!("插件不存在：{key}"));
    }
    let mut state = read_enable_state(plugins_root);
    state.insert(key.to_string(), enabled);
    write_enable_state(plugins_root, &state)?;
    if !enabled {
        // 停用 = 立刻收掉它在跑的一切（进程不该在「已停用」之后还活着）。
        let _ = crate::plugin_runtime::stop(key);
        crate::plugin_toolchain::stop_running(key);
        crate::plugin_host::close(key);
    }
    Ok(enabled)
}

/// 从本地路径安装插件。支持两种输入：
///
///  · **目录**：目录里必须直接有清单（`lunac-plugin.json`）；
///  · **.zip 文件**：与市场下载走同一套 `extract_zip` + 校验 + 原子替换。
///
/// 用于「自己写的插件 / 从别处拷来的插件」：校验同一套规则，落盘走同样的 staging +
/// 原子替换，依赖也会装。
pub fn install_local(path: &str, plugins_root: &Path) -> Result<String, String> {
    let src = PathBuf::from(path.trim());
    if !src.exists() {
        return Err(format!("路径不存在：{}", src.display()));
    }
    if src.is_file() {
        // 本地 `.zip`：读进内存后完全走市场那条安装路径（同一套解压 / 越界 / 体积上限）。
        let meta = fs::metadata(&src).map_err(|e| format!("读文件信息失败：{e}"))?;
        if meta.len() > MAX_ARCHIVE_BYTES {
            return Err(format!(
                "压缩包超过上限（{} MB）",
                MAX_ARCHIVE_BYTES / 1024 / 1024
            ));
        }
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if ext != "zip" {
            return Err(format!("只能装文件夹或 .zip：{}", src.display()));
        }
        let bytes = fs::read(&src).map_err(|e| format!("读压缩包失败：{e}"))?;
        let _gate = try_begin_install("本地插件包")?;
        reset_cancel_flags();
        let result = install_from_bytes_with_progress(&bytes, plugins_root);
        finish_install_state();
        return result;
    }
    if !src.is_dir() {
        return Err(format!("不是文件夹：{}", src.display()));
    }
    let src = src
        .canonicalize()
        .map_err(|e| format!("目录不可用：{e}"))?;
    let manifest_path = src.join(MANIFEST_FILE);
    let text = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("读清单失败（目录里要有 {MANIFEST_FILE}）：{e}"))?;
    let manifest = parse_manifest(&text)?;
    // 入口按 ABI 校验（v2 允许非 .js 入口）。
    let entry = safe_join(&src, &manifest.entry)
        .ok_or_else(|| format!("entry 越界：{}", manifest.entry))?;
    if !entry.is_file() {
        return Err(format!("清单里写的入口不存在：{}", manifest.entry));
    }
    let _gate = try_begin_install("本地插件")?;
    reset_cancel_flags();
    let id = manifest.id.clone();
    let result = (|| -> Result<String, String> {
        let staging = plugins_root.join(format!(".staging-local-{}", nonce()));
        let _ = fs::remove_dir_all(&staging);
        copy_tree(&src, &staging)?;
        install_dependencies(
            &staging,
            &id,
            &manifest.dependencies,
            &downloads_dir(plugins_root),
        )?;
        commit_staging(&staging, plugins_root, &id)?;
        Ok(id.clone())
    })();
    finish_install_state();
    result
}

/// 递归复制目录（跳过 `.git` 之类的大目录不大可能出现在插件里的东西，这里只跳隐藏 VCS 目录）。
pub(super) fn copy_tree(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("建目录失败：{e}"))?;
    let entries = fs::read_dir(src).map_err(|e| format!("读目录失败：{e}"))?;
    for e in entries.flatten() {
        let from = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if name == ".git" || name == ".svn" {
            continue;
        }
        let to = dst.join(&name);
        if from.is_dir() {
            copy_tree(&from, &to)?;
        } else if from.is_file() {
            fs::copy(&from, &to).map_err(|e| format!("复制 {name} 失败：{e}"))?;
        }
    }
    Ok(())
}

/// 把 staging 目录原子换到 `<plugins_root>/<id>`（旧的先备份，成功才删）。
pub(super) fn commit_staging(staging: &Path, plugins_root: &Path, id: &str) -> Result<(), String> {
    let dir = plugins_root.join(id);
    let stamp = nonce();
    let backup = plugins_root.join(format!(".old-{stamp}"));
    let had_old = dir.exists();
    if had_old {
        let _ = fs::remove_dir_all(&backup);
        fs::rename(&dir, &backup).map_err(|e| format!("备份旧插件失败：{e}"))?;
    }
    if let Err(e) = fs::rename(staging, &dir) {
        let _ = fs::remove_dir_all(staging);
        if had_old {
            let _ = fs::rename(&backup, &dir);
        }
        return Err(format!("落盘插件失败：{e}"));
    }
    if had_old {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(())
}

/// 已安装插件里「启用 + 可开窗」的那些（启动器索引与插件窗口用）。
pub fn launchable_installed(plugins_root: &Path) -> Vec<InstalledPlugin> {
    list_installed(plugins_root)
        .into_iter()
        .filter(|p| p.valid && p.enabled && is_launchable_kind(&p.kind))
        .collect()
}

/// 扫插件目录，列出全部已安装插件（坏包也列出来，原因原样带回）。
pub fn list_installed(plugins_root: &Path) -> Vec<InstalledPlugin> {
    let mut out: Vec<InstalledPlugin> = Vec::new();
    let enabled_state = read_enable_state(plugins_root);
    let Ok(entries) = fs::read_dir(plugins_root) else {
        return out;
    };
    for e in entries.flatten() {
        let dir = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if !dir.is_dir() || name.starts_with('.') {
            continue;
        }
        let mut item = InstalledPlugin {
            id: name.clone(),
            name: name.clone(),
            description: String::new(),
            version: String::new(),
            icon: String::new(),
            homepage: String::new(),
            entry: String::new(),
            dir: dir.to_string_lossy().to_string(),
            entry_path: String::new(),
            valid: false,
            error: String::new(),
            deps: 0,
            permissions: Vec::new(),
            has_sidecar: false,
            sidecar: None,
            abi: 1,
            kind: String::new(),
            ui_mode: "none".to_string(),
            category: String::new(),
            platforms: Vec::new(),
            keywords: Vec::new(),
            enabled: true,
        };
        match fs::read_to_string(dir.join(MANIFEST_FILE)) {
            Ok(text) => match parse_manifest(&text) {
                Ok(m) => {
                    item.id = m.id.clone();
                    item.name = if m.name.trim().is_empty() {
                        name.clone()
                    } else {
                        m.name.clone()
                    };
                    item.description = m.description.clone();
                    item.version = m.version.clone();
                    item.icon = m.icon.clone();
                    item.homepage = m.homepage.clone();
                    item.entry = m.entry.clone();
                    item.deps = m.dependencies.len();
                    item.permissions = m.permissions.clone();
                    item.has_sidecar = m.sidecar.is_some();
                    item.sidecar = m.sidecar.as_ref().map(SidecarSummary::from);
                    item.abi = manifest_abi(&m);
                    item.kind = m.kind.as_deref().unwrap_or("").trim().to_string();
                    item.ui_mode = ui_mode_of(&m);
                    item.category = m.category.as_deref().unwrap_or("").trim().to_string();
                    item.platforms = m.platforms.clone();
                    item.keywords = m.keywords.clone();
                    match safe_join(&dir, &m.entry) {
                        Some(p) if p.is_file() => {
                            item.entry_path = p.to_string_lossy().to_string();
                            item.valid = true;
                        }
                        Some(_) => {
                            item.error = format!("入口文件不存在：{}", m.entry);
                        }
                        None => item.error = format!("入口路径越界：{}", m.entry),
                    }
                }
                Err(reason) => item.error = reason,
            },
            Err(e) => item.error = format!("读清单失败：{e}"),
        }
        out.push(item);
    }
    for item in &mut out {
        item.enabled = enabled_state.get(&item.id).copied().unwrap_or(true);
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

// ── 国内直连镜像与自动故障转移 ─────────────────────────────────────
//
// 现实：raw.githubusercontent.com / github.com releases 在国内经常整段不可达。
// 策略是「先直连，再镜像」—— 每条候选都重新过 `validate_public_https_url`，
// 且**镜像下载的二进制必须过 sha256**（见 `require_sha_for_mirror`）。

