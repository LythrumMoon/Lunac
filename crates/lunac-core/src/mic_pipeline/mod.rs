// ── 独立麦克风链 / 音效板 / 声纹 / 变声（第四阶段 A2–A4 的控制面）────
//
// 这个模块只做三件事：
//   1. 把 A1–A4 的配置持久化到 `<root>/config/*.json`；
//   2. 把「输入 / 输出虚拟通道」的冲突检测做成**可单测的纯函数**，并在
//      麦克风激活时真正拦截（`channelConflict` + 中文 `conflictReason`）；
//   3. 提供音效板播放状态机与声纹录入会话，让有麦 / 无麦环境（CI）都能跑。
//
// 音频算法全部在 `tuning_engine::spatial` / `tuning_engine::voice_dsp`，
// 这里不复制 DSP。设备枚举复用 `global_audio` 同一套 `rodio::cpal`。
//
// **通道隔离铁律**：麦克风输出（CABLE Input）和全局输出回环绝不能共用同一条
// VB-Cable，否则游戏语音会串进系统音乐。`detect_channel_conflict` 是唯一的
// 判定入口，`set_mic_config` 在启用时遇到冲突直接拒绝写盘。
//
// 目录布局（每个文件 ≤ 950 行，行为与拆分前完全一致）：
//   · `spatial`     —— A1 空间音效配置面；
//   · `mic_config`  —— A2 麦克风链配置 / 设备快照 / 通道冲突检测；
//   · `soundboard`  —— A2 音效板；
//   · `voiceprint`  —— A3 声纹录入 / 门控；
//   · `voice_fx`    —— A4 变声器配置面；
//   · `telemetry`   —— 实时麦道的遥测 / 版本号共享状态；
//   · `engine_io`   —— 实时麦道的队列 / 重采样 / 设备解析 / 流构造；
//   · `engine_loop` —— 实时麦道处理循环与引擎线程生命周期；
//   · `tests`       —— 原 `mod tests` 全量单测。

use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

// ── 子模块 ─────────────────────────────────────────────────────────

mod engine_io;
mod engine_loop;
mod mic_config;
mod soundboard;
mod spatial;
mod telemetry;
mod voice_fx;
mod voiceprint;

#[cfg(test)]
mod tests;

// ── 对外 API（路径与拆分前完全一致）────────────────────────────────

use engine_io::*;
use engine_loop::*;
use mic_config::*;
use soundboard::*;
use telemetry::*;

pub use mic_config::{
    detect_channel_conflict, filter_virtual_mic_outputs, global_activation_conflict,
    is_global_reserved_virtual_output, load_mic, mic_status, set_mic_config, MicConfig,
    MicConfigOutcome, VIRTUAL_OUTPUT_UNAVAILABLE_HINT,
};
pub use soundboard::{
    add_soundboard_clip, delete_soundboard_clip, mix_soundboard_into, play_soundboard_clip,
    soundboard_clips, stop_soundboard, SoundboardClip,
};
pub use spatial::{load_spatial, set_spatial_config, spatial_presets};
pub use voice_fx::{load_voice_fx, set_voice_fx_config, voice_fx_presets, VoiceFxConfig};
pub use voiceprint::{
    append_enroll_capture, delete_voiceprint, finish_enroll, load_voiceprint, set_voiceprint_config,
    set_voiceprint_live, start_enroll, voiceprint_prompt, voiceprint_similarity, voiceprint_status,
    VoiceprintConfig, VoiceprintStore,
};

/// 实时麦道（独立麦克风管线）是否正在运行。
///
/// 只读遥测里的运行态原子位：给宿主（`lunac-audio.exe` 的空闲看门狗）判定
/// 「现在能不能休眠」用 —— 单独开着麦克风时绝不因为「没在放音乐、没开全局调音」
/// 就把音频引擎杀掉断麦。
pub fn is_running() -> bool {
    telemetry().running.load(std::sync::atomic::Ordering::SeqCst)
}

// ── 路径 / 通用 JSON 读写 ────────────────────────────────────────────

fn spatial_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "tuning", "spatial.json")
}

fn mic_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "tuning", "mic_pipeline.json")
}

fn soundboard_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "tuning", "soundboard.json")
}

fn voiceprint_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "tuning", "voiceprint.json")
}

fn voice_fx_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "tuning", "voice_fx.json")
}

fn hrir_dir(root: &Path) -> PathBuf {
    root.join("cache").join("hrir")
}

/// 可选重模型（声纹 / TSE / RVC）的缓存目录。当前纯 Rust 路径不读它，
/// 但下载器 / 未来 ONNX 后端按需落盘时统一用这个位置。
pub fn audio_models_dir(root: &Path) -> PathBuf {
    root.join("cache").join("models").join("audio")
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("建配置目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("写 {} 失败：{e}", path.display()))
}

fn pick<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| value.get(*key))
}

fn get_str(value: &Value, keys: &[&str]) -> Option<String> {
    pick(value, keys)
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn get_bool(value: &Value, keys: &[&str]) -> Option<bool> {
    pick(value, keys).and_then(Value::as_bool)
}

fn get_f32(value: &Value, keys: &[&str]) -> Option<f32> {
    pick(value, keys).and_then(Value::as_f64).map(|v| v as f32)
}

fn get_u32(value: &Value, keys: &[&str]) -> Option<u32> {
    pick(value, keys)
        .and_then(Value::as_u64)
        .map(|v| v.min(u32::MAX as u64) as u32)
}

fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}
