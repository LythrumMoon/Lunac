//! 系统默认播放设备切换与关机 / 交接恢复。
//!
//! 切片 C5：由 `global_audio.rs` 原样拆出，逻辑与常量一字未改。

use super::*;

/// 当前 Windows 默认播放设备是否**精确等于**配对的那块 VB-Cable 播放端。
///
/// Batch 19：`current_default_is_vbcable` 对普通 `CABLE Input` 与 `CABLE In 16ch`
/// 都返回 true，于是两者之间被系统或别的软件换掉时守护完全看不见，配对端一旦错位
/// 调音插件就收不到声音。这里改成拿 `current_default_output_id()` 与
/// `resolve_cable_playback_endpoint(prefer_16ch)` 的真实 endpoint ID 逐个比对。
pub(super) fn current_default_is_exact_cable(prefer_16ch: bool) -> bool {
    let Ok(current) = crate::audio_endpoint::current_default_output_id() else {
        return false;
    };
    match crate::audio_endpoint::resolve_cable_playback_endpoint(prefer_16ch) {
        Ok(endpoint) => current.eq_ignore_ascii_case(&endpoint.id),
        Err(_) => false,
    }
}

/// 把 Windows 默认播放设备切到 `endpoint_id_or_name`（接受真实 endpoint ID 或友好名）。
///
/// 非 Windows 平台是空实现（`Ok(())`），保证上层调用点跨平台编译。#[cfg(windows)]
pub fn set_windows_default_output(endpoint_id_or_name: &str) -> Result<(), String> {
    let selector = endpoint_id_or_name.trim();
    if selector.is_empty() {
        return Err("没有指定要切换到的播放设备".to_string());
    }
    let endpoint = crate::audio_endpoint::resolve_render_endpoint(selector)?;
    crate::audio_endpoint::set_default_endpoint(&endpoint.id)
}

/// 非 Windows：没有 IPolicyConfig，空实现。
#[cfg(not(windows))]
pub fn set_windows_default_output(_endpoint_id_or_name: &str) -> Result<(), String> {
    Ok(())
}

/// 纯函数：从候选物理输出里挑出「没有记录可回退时」要切回的那台。
///
/// `candidates` 是 `(endpoint id, 友好名)`，调用方已经排掉所有 VB-Audio 端点；
/// `saved_selected` 命中不到（没选过 / 设备已拔掉）时退回第一台物理输出。
pub(super) fn pick_fallback_output_id(
    candidates: &[(&str, &str)],
    saved_selected: Option<&str>,
) -> Option<String> {
    let wanted = saved_selected.map(str::trim).filter(|value| !value.is_empty());
    if let Some(wanted) = wanted {
        if let Some(found) = candidates
            .iter()
            .find(|(id, name)| *id == wanted || *name == wanted)
        {
            return Some(found.0.to_string());
        }
    }
    candidates.first().map(|(id, _)| (*id).to_string())
}

/// 没有「接管前」记录时的兜底回退：只有当前默认播放设备确实还陷在 VB-Cable 上，
/// 才把它切回一台物理输出（优先用户上次选的那台），避免用户彻底没声音。
///
/// Batch 23：候选一律来自 `audio_endpoint::list_render_endpoints()` 的真实
/// `IMMDevice` endpoint，**绝不用 cpal 的设备 ID**——`set_windows_default_output`
/// 内部走 `resolve_render_endpoint`，只认 IMMDevice ID / 友好名。
pub(super) fn restore_fallback_default_output(root: &Path) -> Result<bool, String> {
    // T1：别的活跃进程正在托管全局音频桥 ⇒ `CABLE Input` 是它要的默认设备，
    // 绝不是崩溃残留。此时切回物理扬声器会和它的守护互相拉扯（用户听到一卡）。
    if another_process_holds_bridge() {
        eprintln!("[global-audio] another Lunac process owns the global bridge; skip restoring default output");
        return Ok(false);
    }
    if !current_default_is_vbcable() {
        return Ok(false);
    }
    let endpoints = crate::audio_endpoint::list_render_endpoints()?;
    let candidates: Vec<(&str, &str)> = endpoints
        .iter()
        .filter(|endpoint| !is_vbcable_output(&endpoint.name))
        .map(|endpoint| (endpoint.id.as_str(), endpoint.name.as_str()))
        .collect();
    let Some(fallback) =
        pick_fallback_output_id(&candidates, saved_selected_output(root).as_deref())
    else {
        eprintln!("[global-audio] fallback restore skipped: no physical output device found");
        return Ok(false);
    };
    match set_windows_default_output(&fallback) {
        Ok(()) => {
            eprintln!("[global-audio] fallback restore default output -> {fallback}");
            Ok(true)
        }
        Err(error) => {
            eprintln!("[global-audio] fallback restore default output failed: {error}");
            Err(error)
        }
    }
}

/// 把 Windows 默认播放设备恢复成接管前保存的那台物理设备，并清掉持久化记录。
///
/// 返回 `Ok(true)` = 真的做了恢复；`Ok(false)` = 没有可恢复的记录（没接管过）。
pub fn restore_default_output(root: &Path) -> Result<bool, String> {
    let Some(saved) = load_original_default_output(root) else {
        return restore_fallback_default_output(root);
    };
    #[cfg(windows)]
    {
        set_windows_default_output(&saved)?;
        clear_original_default_output(root);
        Ok(true)
    }
    #[cfg(not(windows))]
    {
        // 没有可接管的默认设备：记录直接清掉，免得下次启动又撞上。
        let _ = &saved;
        clear_original_default_output(root);
        Ok(false)
    }
}

/// 持久化配置里是否处于全局（`global`）模式。
pub fn is_global_mode_configured(root: &Path) -> bool {
    normalize_mode(&load_config(root).audio_mode) == "global"
}

/// 进程退出专用：停止回环桥并还原 Windows 默认播放设备，但**不覆写**磁盘上的
/// `audio_mode`，这样下次启动若 `DSP 开关` 与 `global` 仍同时开启，可以自动重新接管。
pub fn shutdown_keep_mode(root: &Path) {
    stop_endpoint_watch();
    if bridge_owner_taken_over(root) {
        // A2：热替换（hot-swap）时旧进程退出，新 daemon 已经接管桥与默认设备。
        // 这时候回退默认播放设备 = 把刚接管的托管当场拆掉（用户听到断流）。
        eprintln!("[global-audio] shutdown: bridge already owned by another process, skip restoring default output");
        stop_bridge();
        return;
    }
    stop_bridge();
    if let Err(error) = restore_default_output(root) {
        eprintln!("[global-audio] shutdown restore default output failed: {error}");
    }
    clear_bridge_owner(root);
}

/// 热更新 / 重启换壳专用平滑交接：只快速停止 WASAPI 采集/播放流并释放设备句柄，
/// **不**把 Windows 默认输出还原回物理扬声器（保持默认输出仍在 `CABLE In 16ch`），
/// 新 daemon 起来后毫秒级重新接管桥 —— 消灭「先切回扬声器再切回 CABLE」的双重空挡。
/// 常规退出仍然走 [`shutdown_keep_mode`]（停桥 + 还原物理默认输出）。
pub fn shutdown_for_handover(root: &Path) {
    stop_endpoint_watch();
    stop_bridge();
    // 故意不调用 restore_default_output / clear_bridge_owner：默认输出留在 CABLE 上，
    // 桥接管标记留给新 daemon 覆盖。
    let _ = root;
}

// ── 桥接管标记（热替换不互抢）─────────────────────────────────────────
