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
//   · `app_loopback` —— Wave 3A 按应用（PID）混音注册表 + Process Loopback 捕获骨架；
//   · `tests`       —— 原 `mod tests` 全量单测。

use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

// ── 子模块 ─────────────────────────────────────────────────────────

mod app_loopback;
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
    is_global_reserved_virtual_output, load_mic, mic_status, normalize_game_voice_mode,
    set_mic_config, MicConfig, MicConfigOutcome, DEFAULT_MIXER_MASTER_VOLUME,
    GAME_VOICE_MODE_ISOLATED, GAME_VOICE_MODE_MIXER, ISOLATED_SAFE_HINT,
    MAX_MIXER_MASTER_VOLUME, VIRTUAL_OUTPUT_UNAVAILABLE_HINT,
};
pub use soundboard::{
    add_soundboard_clip, delete_soundboard_clip, effective_mix_linear, mix_soundboard_into,
    play_soundboard_clip, set_clip_mix_volume, soundboard_clips, stop_soundboard,
    update_soundboard_clip, SoundboardClip,
};
pub use app_loopback::{
    list_app_mix_targets, mix_active_apps_into, push_app_pcm, set_app_mix, AppMixTarget,
    CAPTURE_MODE_FALLBACK, CAPTURE_MODE_LOOPBACK, DEFAULT_APP_MIX_VOLUME, MAX_APP_MIX_VOLUME,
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

// ── 活跃音源快照（类「音量合成器」视图）────────────────────────────

/// 常见「会发声 / 媒体类」应用的映像名（小写比较），用于轻量枚举发声会话。
#[cfg(windows)]
const MEDIA_APP_EXES: [&str; 20] = [
    "spotify.exe",
    "discord.exe",
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "opera.exe",
    "brave.exe",
    "qqmusic.exe",
    "cloudmusic.exe",
    "kugou.exe",
    "kuwo.exe",
    "foobar2000.exe",
    "vlc.exe",
    "obs64.exe",
    "cs2.exe",
    "valorant.exe",
    "tslgame.exe",
    "javaw.exe",
    "genshinimpact.exe",
    "wechat.exe",
];

/// 本机进程 `(pid, 映像名)`（手写 kernel32 FFI，与 `music_spotify::process_names`
/// 同款：不新增 `windows` crate feature，一次 Toolhelp 快照 < 5 ms，不阻塞。
/// 读不到就当空表 —— 前端只把它当状态视图用）。
#[cfg(windows)]
fn running_processes() -> Vec<(u32, String)> {
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const INVALID_HANDLE_VALUE: isize = -1;
    const MAX_PATH: usize = 260;

    #[repr(C)]
    #[allow(non_snake_case)]
    struct PROCESSENTRY32W {
        dwSize: u32,
        cntUsage: u32,
        th32ProcessID: u32,
        th32DefaultHeapID: usize,
        th32ModuleID: u32,
        cntThreads: u32,
        th32ParentProcessID: u32,
        pcPriClassBase: i32,
        dwFlags: u32,
        szExeFile: [u16; MAX_PATH],
    }

    #[allow(clashing_extern_declarations)]
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
        fn Process32FirstW(snapshot: isize, entry: *mut PROCESSENTRY32W) -> i32;
        fn Process32NextW(snapshot: isize, entry: *mut PROCESSENTRY32W) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }

    let mut list = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == 0 || snapshot == INVALID_HANDLE_VALUE {
            return list;
        }
        // `dwSize` 必须在第一次调用前填好，否则 Process32FirstW 直接失败。
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(MAX_PATH);
                list.push((
                    entry.th32ProcessID,
                    String::from_utf16_lossy(&entry.szExeFile[..len]),
                ));
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
    }
    list
}

/// 当前正在运行的常见发声 / 媒体类应用（最多 24 条）。
///
/// 每条都带 `isolatedFromMic: true`：这些声音一律不会传进虚拟麦，前端据此明示
/// 「已被隔离，队友听不到」。
fn active_audio_apps() -> Vec<Value> {
    #[cfg(windows)]
    {
        let mut apps = Vec::new();
        for (pid, name) in running_processes() {
            if pid == 0 {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            if !MEDIA_APP_EXES.iter().any(|exe| lower == *exe) {
                continue;
            }
            apps.push(json!({
                "pid": pid,
                "name": name,
                "isolatedFromMic": true,
                "isolated_from_mic": true,
            }));
            if apps.len() >= 24 {
                break;
            }
        }
        apps
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// `GET /api/tuning/mic/sessions`：当前可管理的音源快照。
///
/// 一次性给出「模式 + 混音总音量 + 音效板片段（含是否正在播）+ 本机发声应用」，
/// 让界面能画出一张类音量合成器的状态视图，并明确标示哪些应用已被隔离、
/// 绝不会把声音传给队友。
pub fn list_audio_sessions(root: &Path) -> Value {
    let config = load_mic(root);
    let mode = normalize_game_voice_mode(&config.game_voice_mode);
    let master = config.mixer_master_volume;
    let clips = session_clips_value(root);
    let mut apps = active_audio_apps();
    // Wave 3A：把注册表里的每应用开关 / 独立音量 / 捕获模式并进 activeApps。
    app_loopback::merge_session_app_mix(&mut apps);
    let mut value = json!({
        "ok": true,
        "gameVoiceMode": mode.as_str(),
        "game_voice_mode": mode.as_str(),
        "mixerMasterVolume": master,
        "mixer_master_volume": master,
        "clips": clips,
        "activeApps": apps,
    });
    value["active_apps"] = value["activeApps"].clone();
    value["mixerActive"] = json!(mode == GAME_VOICE_MODE_MIXER);
    value["mixer_active"] = json!(mode == GAME_VOICE_MODE_MIXER);
    value["bluetoothSafeHint"] = json!(ISOLATED_SAFE_HINT);
    value["hint"] = json!(ISOLATED_SAFE_HINT);
    value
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
