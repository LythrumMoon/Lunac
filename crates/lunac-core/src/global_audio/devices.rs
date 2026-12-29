//! VB-Cable 名称匹配与物理输出设备枚举 / 选择（纯函数为主，便于单测）。
//!
//! 切片 C5：由 `global_audio.rs` 原样拆出，逻辑与常量一字未改。

use super::*;

/// 播放端点是否是 VB-Cable 的输入侧（系统往这里写，兼容 `CABLE Input` 与 `CABLE In 16ch`）。
pub fn is_vbcable_output(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.contains("cable input")
        || lower.contains("cable in ")
        || lower == "cable in"
        || lower.contains("vb-audio")
}

/// 录音端点是否是 VB-Cable 的输出侧（本模块从这里采集）。
pub fn is_vbcable_input(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.contains("cable output") || lower.contains("vb-audio")
}

pub(super) fn force_absent() -> bool {
    std::env::var(FORCE_ABSENT_ENV)
        .map(|value| value.trim() == "1")
        .unwrap_or(false)
}

// ── DTO ─────────────────────────────────────────────────────────────

pub(super) struct DeviceEntry {
    pub(super) device: cpal::Device,
    pub(super) id: String,
    pub(super) name: String,
    pub(super) is_default: bool,
}

pub(super) struct DeviceProbe {
    pub(super) outputs: Vec<DeviceEntry>,
    pub(super) inputs: Vec<DeviceEntry>,
    /// 枚举阶段的一句人话原因（无设备 / 驱动异常），不给界面抛栈。
    pub(super) error: Option<String>,
}

pub(super) fn entry_of(device: cpal::Device, default_id: Option<&str>) -> Option<DeviceEntry> {
    let name = device
        .description()
        .map(|description| description.name().to_string())
        .unwrap_or_default();
    let id = device
        .id()
        .map(|id| id.to_string())
        .unwrap_or_else(|_| name.clone());
    if name.trim().is_empty() && id.trim().is_empty() {
        return None;
    }
    let name = if name.trim().is_empty() {
        id.clone()
    } else {
        name
    };
    let is_default = default_id == Some(id.as_str());
    Some(DeviceEntry {
        device,
        id,
        name,
        is_default,
    })
}

pub(super) fn default_device_id(device: Option<cpal::Device>) -> Option<String> {
    device
        .and_then(|device| device.id().ok())
        .map(|id| id.to_string())
}

/// 枚举输入 / 输出设备。任何一步失败都只记一句 error，返回已经拿到的那部分。
pub(super) fn probe_devices() -> DeviceProbe {
    let host = cpal::default_host();
    let default_output = default_device_id(host.default_output_device());
    let default_input = default_device_id(host.default_input_device());
    let mut error = None;

    let mut outputs = Vec::new();
    match host.output_devices() {
        Ok(devices) => {
            for device in devices {
                if let Some(entry) = entry_of(device, default_output.as_deref()) {
                    outputs.push(entry);
                }
            }
        }
        Err(e) => error = Some(format!("枚举输出设备失败：{e}")),
    }

    let mut inputs = Vec::new();
    match host.input_devices() {
        Ok(devices) => {
            for device in devices {
                if let Some(entry) = entry_of(device, default_input.as_deref()) {
                    inputs.push(entry);
                }
            }
        }
        Err(e) => {
            if error.is_none() {
                error = Some(format!("枚举输入设备失败：{e}"));
            }
        }
    }

    DeviceProbe {
        outputs,
        inputs,
        error,
    }
}

/// 名称里是不是 16 声道那版虚拟声卡（`CABLE-16ch` / `CABLE Input-16ch`）。
///
/// 同一台机器上可能同时装了普通 `CABLE` 与 16 声道包：16 声道版能满足多声道
/// 声场，所以优先选它。
pub fn is_vbcable_16ch(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.contains("16ch") || lower.contains("16-ch") || lower.contains("16 ch")
}

/// 播放侧是不是 VB-Cable 的 `CABLE Input` 或 `CABLE In 16ch`（真实 Windows 名不含 `put`）。
pub(super) fn is_cable_playback(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.contains("cable input") || lower.contains("cable in ") || lower == "cable in"
}

/// 录音侧是不是 VB-Cable 的 `CABLE Output`。
pub(super) fn is_cable_capture(name: &str) -> bool {
    name.trim().to_ascii_lowercase().contains("cable output")
}

/// **成对**挑出虚拟声卡：`CABLE Input`（播放侧）+ `CABLE Output`（录音侧）。
///
/// 同一台机器可能同时装了普通 `CABLE` 与 `16ch` 包：必须同版本配对 ——
/// 16 声道的 `CABLE Input` 只能配 16 声道的 `CABLE Output`，普通版只能配普通版。
/// 「系统写进普通 CABLE Input、后端却采 16ch CABLE Output」这种错配会让桥永远收不到
/// 样本（系统有声、DSP 空转），比没有虚拟声卡更难查。
pub(super) fn matched_cable<'a>(probe: &'a DeviceProbe) -> Option<(&'a DeviceEntry, &'a DeviceEntry)> {
    if force_absent() {
        return None;
    }
    let outputs: Vec<String> = probe.outputs.iter().map(|entry| entry.name.clone()).collect();
    let inputs: Vec<String> = probe.inputs.iter().map(|entry| entry.name.clone()).collect();
    let (playback_name, capture_name) = pair_cable_names(&outputs, &inputs)?;
    let playback = probe.outputs.iter().find(|entry| entry.name == playback_name)?;
    let capture = probe.inputs.iter().find(|entry| entry.name == capture_name)?;
    Some((playback, capture))
}

/// 纯函数版的成对匹配（便于单测）：返回 `(CABLE Input 名, CABLE Output 名)`。
///
/// 16 声道版优先，其次普通版；两档都要求两侧同版本 —— 严禁「普通 CABLE Input +
/// 16ch CABLE Output」这种错配（那样系统声音进一个设备、我们却从另一个设备采）。
///
/// Batch 20：单线缆版 VB-Audio 只暴露 `CABLE In 16ch` / `CABLE Input`（两个播放
/// 端点）与**唯一一个** `CABLE Output`（没有 `CABLE Output 16ch`）。这种机器上
/// 「同版本严格配对」永远配不上，于是补一档：机器上根本不存在 16ch 录音端点时，
/// 允许 `16ch 播放 + 普通录音` 配对（同一根虚拟线缆，不会错配到别台设备）。
/// 一旦存在 16ch 录音端点，仍然严格同版本 —— 那种「16ch 播放 + 普通录音」才是
/// 真错配。
pub fn pair_cable_names(outputs: &[String], inputs: &[String]) -> Option<(String, String)> {
    let strict = |want_16ch: bool| -> Option<(String, String)> {
        let playback = outputs
            .iter()
            .find(|name| is_cable_playback(name) && is_vbcable_16ch(name) == want_16ch)?;
        let capture = inputs
            .iter()
            .find(|name| is_cable_capture(name) && is_vbcable_16ch(name) == want_16ch)?;
        Some((playback.clone(), capture.clone()))
    };

    // ① 严格同版本：16ch 配 16ch。
    if let Some(pair) = strict(true) {
        return Some(pair);
    }
    // ② 单线缆兜底：机器上压根没有 16ch 录音端点时，16ch 播放配普通录音。
    let has_16ch_capture = inputs
        .iter()
        .any(|name| is_cable_capture(name) && is_vbcable_16ch(name));
    if !has_16ch_capture {
        let playback = outputs
            .iter()
            .find(|name| is_cable_playback(name) && is_vbcable_16ch(name));
        let capture = inputs
            .iter()
            .find(|name| is_cable_capture(name) && !is_vbcable_16ch(name));
        if let (Some(playback), Some(capture)) = (playback, capture) {
            return Some((playback.clone(), capture.clone()));
        }
    }
    // ③ 严格普通版配对。
    strict(false)
}

pub(super) fn detect_vbcable(probe: &DeviceProbe) -> (Option<String>, Option<String>, bool) {
    match matched_cable(probe) {
        Some((playback, capture)) => (
            Some(playback.name.clone()),
            Some(capture.name.clone()),
            true,
        ),
        None => (None, None, false),
    }
}

pub(super) fn vbcable_installed() -> bool {
    detect_vbcable(&probe_devices()).2
}

/// 选物理输出：显式请求 > 系统默认 > 第一个；**一律排掉 VB-Audio 端点**。
pub(super) fn find_output<'a>(probe: &'a DeviceProbe, wanted: Option<&str>) -> Option<&'a DeviceEntry> {
    let candidates: Vec<&DeviceEntry> = probe
        .outputs
        .iter()
        .filter(|entry| !is_vbcable_output(&entry.name))
        .collect();
    find_output_in(&candidates, wanted)
}

/// 纯函数版：从已过滤的物理输出候选里挑一台。
///
/// A1：`wanted` 是持久化下来的 `selectedOutput`。开机自启时按 GUID 可能一时匹配
/// 不到（枚举顺序 / 换 USB 口），所以分三层回退：
/// ① 精确命中（ID 或完整友好名）；
/// ② 友好名模糊匹配（大小写不敏感的子串，处理驱动追加的 `(2- USB Audio)` 后缀）；
/// ③ 系统默认扬声器 / 第一台物理输出。
///
/// 用闭包取 `id` / `name` / `is_default`，好让单测不依赖真实 cpal 设备。
pub(super) fn find_output_in<'a>(
    candidates: &[&'a DeviceEntry],
    wanted: Option<&str>,
) -> Option<&'a DeviceEntry> {
    pick_output(
        candidates,
        |entry| entry.id.as_str(),
        |entry| entry.name.as_str(),
        |entry| entry.is_default,
        wanted,
    )
}

/// 友好名的主名（括号前的部分）：`"speakers (realtek usb audio)"` → `"speakers"`。
///
/// 仅用于模糊匹配时的兜底比较（驱动会在括号里追加 `2- USB Audio` 之类的后缀），
/// 结果只参与相等比较，绝不单独用来选设备。
pub(super) fn output_base_name(name: &str) -> &str {
    name.split('(').next().unwrap_or(name).trim()
}

/// A1：把「显式请求 / 持久化 GUID / 持久化友好名」折成有序的匹配层（去重、跳过空值）。
///
/// 开机自启时 `set_mode` 拿到的是持久化的 GUID（`main.rs` 传 `saved_selected_output`），
/// 而 GUID 在驱动 / 枚举就绪前可能查不到 —— 这时必须退到友好名那一层，而不是直接
/// 落到「第一台碰巧枚举到的设备」。
pub(super) fn output_selector_layers(
    requested: Option<&str>,
    saved_id: Option<&str>,
    saved_name: Option<&str>,
) -> Vec<String> {
    let mut layers: Vec<String> = Vec::new();
    for raw in [requested, saved_id, saved_name] {
        if let Some(value) = raw.map(str::trim).filter(|value| !value.is_empty()) {
            if !layers.iter().any(|seen| seen == value) {
                layers.push(value.to_string());
            }
        }
    }
    layers
}

/// 只做「精确 / 模糊」两级匹配，**不做**默认设备兜底。
pub(super) fn match_output<'a, T>(
    candidates: &[&'a T],
    id_of: impl Fn(&'a T) -> &'a str,
    name_of: impl Fn(&'a T) -> &'a str,
    selector: &str,
) -> Option<&'a T> {
    let wanted = selector.trim();
    if wanted.is_empty() {
        return None;
    }
    if let Some(found) = candidates
        .iter()
        .copied()
        .find(|entry| id_of(entry) == wanted || name_of(entry) == wanted)
    {
        return Some(found);
    }
    let needle = wanted.to_lowercase();
    let base = output_base_name(&needle);
    candidates.iter().copied().find(|entry| {
        let name = name_of(entry).to_lowercase();
        if name.is_empty() {
            return false;
        }
        // ① 子串命中；② 括号前的主名相同（驱动改过 `(… 2- USB …)` 后缀的情况）。
        name.contains(&needle)
            || needle.contains(&name)
            || (!base.is_empty() && output_base_name(&name) == base)
    })
}

/// 按 selector 匹配**物理**输出（排掉 VB-Audio 端点），匹配不到返回 `None`。
pub(super) fn find_output_matching<'a>(probe: &'a DeviceProbe, selector: &str) -> Option<&'a DeviceEntry> {
    let candidates: Vec<&DeviceEntry> = probe
        .outputs
        .iter()
        .filter(|entry| !is_vbcable_output(&entry.name))
        .collect();
    match_output(
        &candidates,
        |entry| entry.id.as_str(),
        |entry| entry.name.as_str(),
        selector,
    )
}

pub(super) fn pick_output<'a, T>(
    candidates: &[&'a T],
    id_of: impl Fn(&'a T) -> &'a str,
    name_of: impl Fn(&'a T) -> &'a str,
    is_default: impl Fn(&'a T) -> bool,
    wanted: Option<&str>,
) -> Option<&'a T> {
    if let Some(wanted) = wanted {
        if let Some(found) = match_output(candidates, &id_of, &name_of, wanted) {
            return Some(found);
        }
    }
    candidates
        .iter()
        .copied()
        .find(|entry| is_default(entry))
        .or_else(|| candidates.first().copied())
}

// ── 持久化（`config/global_audio.json`）──────────────────────────────
