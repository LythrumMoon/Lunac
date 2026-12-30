// A2：音效板（片段持久化 / 解码 / 本地监听 / 混音）。

use super::*;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use rodio::Source;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

// ═════════════════════════════════════════════════════════════════════
// A2：音效板
// ═════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SoundboardClip {
    pub id: String,
    pub name: String,
    pub path: String,
    pub hotkey: String,
    pub gain_db: f32,
    pub monitor_local: bool,
    pub send_to_mic: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SoundboardStore {
    clips: Vec<SoundboardClip>,
}

fn load_soundboard(root: &Path) -> SoundboardStore {
    read_json(&soundboard_path(root)).unwrap_or_default()
}

pub(super) struct RuntimeState {
    pub(super) enroll_root: Option<PathBuf>,
    pub(super) enroll_samples: Vec<f32>,
    pub(super) enroll_sample_rate: u32,
    pub(super) enroll_simulated: bool,
    pub(super) live_similarity: f32,
    pub(super) gate_open: bool,
    pub(super) playing_clip: Option<String>,
    pub(super) stop_flag: Option<Arc<AtomicBool>>,
    pub(super) mix_pcm: Vec<f32>,
    pub(super) mix_pos: usize,
    pub(super) mix_gain_db: f32,
    /// 实时麦道推下来的「当前是否允许把音效混进虚拟麦」：
    /// `isolated` ⇒ `false`（只剩本地监听），`mixer` ⇒ `true`。
    pub(super) mic_mix_allowed: bool,
    /// 当前生效的混音总音量（`mixerMasterVolume`）。
    pub(super) mixer_master_volume: f32,
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self {
            enroll_root: None,
            enroll_samples: Vec::new(),
            enroll_sample_rate: 0,
            enroll_simulated: false,
            live_similarity: 0.0,
            gate_open: false,
            playing_clip: None,
            stop_flag: None,
            mix_pcm: Vec::new(),
            mix_pos: 0,
            mix_gain_db: 0.0,
            // 未收到模式前的历史默认：允许混音（等价于 0 dB × 1.0 的中性状态）。
            // 实时麦道每块 PCM 都会用 `apply_game_voice_mode` 覆盖成真实模式。
            mic_mix_allowed: true,
            mixer_master_volume: 1.0,
        }
    }
}

pub(super) fn runtime() -> &'static Mutex<RuntimeState> {
    static RUNTIME: OnceLock<Mutex<RuntimeState>> = OnceLock::new();
    RUNTIME.get_or_init(|| Mutex::new(RuntimeState::default()))
}

pub(super) fn lock_runtime() -> std::sync::MutexGuard<'static, RuntimeState> {
    runtime()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn clips_value(store: &SoundboardStore, playing: Option<&str>) -> Value {
    json!({
        "ok": true,
        "clips": store.clips,
        "playingClipId": playing,
        "playing_clip_id": playing,
    })
}

pub fn soundboard_clips(root: &Path) -> Value {
    let store = load_soundboard(root);
    let playing = lock_runtime().playing_clip.clone();
    clips_value(&store, playing.as_deref())
}

fn sanitize_clip(raw: &Value) -> Result<SoundboardClip, String> {
    let name = get_str(raw, &["name"]).unwrap_or_default();
    if name.trim().is_empty() {
        return Err("音效名称不能为空".to_string());
    }
    let path = get_str(raw, &["path"]).unwrap_or_default();
    if path.trim().is_empty() {
        return Err("音效文件路径不能为空".to_string());
    }
    if !Path::new(path.trim()).is_file() {
        return Err(format!("音效文件不存在：{path}"));
    }
    let gain = get_f32(raw, &["gainDb", "gain_db"]).unwrap_or(0.0);
    if !(-24.0..=24.0).contains(&gain) {
        return Err("音效 gainDb 必须在 -24–24 dB 之间".to_string());
    }
    Ok(SoundboardClip {
        id: get_str(raw, &["id"]).unwrap_or_default(),
        name: name.trim().to_string(),
        path: path.trim().to_string(),
        hotkey: get_str(raw, &["hotkey"]).unwrap_or_default(),
        gain_db: gain,
        monitor_local: get_bool(raw, &["monitorLocal", "monitor_local"]).unwrap_or(true),
        send_to_mic: get_bool(raw, &["sendToMic", "send_to_mic"]).unwrap_or(true),
    })
}

pub fn add_soundboard_clip(root: &Path, body: &Value) -> Result<Value, String> {
    let mut clip = sanitize_clip(body)?;
    let mut store = load_soundboard(root);
    if clip.id.trim().is_empty() {
        clip.id = format!("clip-{}", now_millis());
    }
    if let Some(existing) = store.clips.iter_mut().find(|item| item.id == clip.id) {
        *existing = clip.clone();
    } else {
        store.clips.push(clip.clone());
    }
    write_json(&soundboard_path(root), &store)?;
    let playing = lock_runtime().playing_clip.clone();
    let mut value = clips_value(&store, playing.as_deref());
    value["clip"] = serde_json::to_value(&clip).unwrap_or(Value::Null);
    Ok(value)
}

pub fn delete_soundboard_clip(root: &Path, id: &str) -> Result<Value, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("缺少 clipId".to_string());
    }
    let mut store = load_soundboard(root);
    let before = store.clips.len();
    store.clips.retain(|clip| clip.id != id);
    if store.clips.len() == before {
        return Err(format!("没有这个音效：{id}"));
    }
    write_json(&soundboard_path(root), &store)?;
    let playing = lock_runtime().playing_clip.clone();
    Ok(clips_value(&store, playing.as_deref()))
}

/// 实时调整某个片段送进语音的混音增益（dB）。
///
/// 音量合成器里拖动滑块时调用：如果该片段正在播放，立刻把新增益写进
/// `RuntimeState.mix_gain_db`，下一块 PCM 就按新音量混入（无需重播 / 重新解码）。
/// 返回值：该片段此刻是否正在播放。
pub fn set_clip_mix_volume(root: &Path, id: &str, gain_db: f32) -> bool {
    let _ = root;
    let id = id.trim();
    if id.is_empty() {
        return false;
    }
    let gain = if gain_db.is_finite() {
        gain_db.clamp(-24.0, 24.0)
    } else {
        0.0
    };
    let mut state = lock_runtime();
    if state.playing_clip.as_deref() == Some(id) {
        state.mix_gain_db = gain;
        true
    } else {
        false
    }
}

/// `POST /api/tuning/soundboard/update`：按 `id` 实时更新片段的增益 / 送麦 / 本地监听。
///
/// 正在播放的片段会同步到运行时：`gainDb` 立刻改混音音量；`sendToMic` 关掉时
/// 立刻抽掉送麦的 PCM（玩家在音量合成器里静音就该当场消音），重新打开则补解码。
pub fn update_soundboard_clip(root: &Path, body: &Value) -> Result<Value, String> {
    let id = get_str(body, &["clipId", "clip_id", "id"]).unwrap_or_default();
    if id.trim().is_empty() {
        return Err("缺少 clipId".to_string());
    }
    let id = id.trim().to_string();
    let mut store = load_soundboard(root);
    let Some(index) = store.clips.iter().position(|clip| clip.id == id) else {
        return Err(format!("没有这个音效：{id}"));
    };
    let mut clip = store.clips[index].clone();
    if let Some(gain) = get_f32(body, &["gainDb", "gain_db"]) {
        if !gain.is_finite() || !(-24.0..=24.0).contains(&gain) {
            return Err("音效 gainDb 必须在 -24–24 dB 之间".to_string());
        }
        clip.gain_db = gain;
    }
    if let Some(flag) = get_bool(body, &["sendToMic", "send_to_mic"]) {
        clip.send_to_mic = flag;
    }
    if let Some(flag) = get_bool(body, &["monitorLocal", "monitor_local"]) {
        clip.monitor_local = flag;
    }
    if let Some(name) = get_str(body, &["name"]) {
        if !name.trim().is_empty() {
            clip.name = name.trim().to_string();
        }
    }
    if let Some(hotkey) = get_str(body, &["hotkey"]) {
        clip.hotkey = hotkey;
    }
    store.clips[index] = clip.clone();
    write_json(&soundboard_path(root), &store)?;

    // 实时生效：只有正在播的那一条需要动运行时。
    let playing_id = lock_runtime().playing_clip.clone();
    let is_playing = playing_id.as_deref() == Some(clip.id.as_str());
    if is_playing {
        set_clip_mix_volume(root, &clip.id, clip.gain_db);
        let mut state = lock_runtime();
        if clip.send_to_mic {
            let need_decode = state.mix_pcm.is_empty() || state.mix_pos >= state.mix_pcm.len();
            if need_decode {
                if let Some(pcm) = decode_clip_pcm(Path::new(clip.path.trim())) {
                    state.mix_pcm = pcm;
                    state.mix_pos = 0;
                }
            }
        } else {
            // 送麦关掉：立刻停止向虚拟麦注入（本地监听不受影响）。
            state.mix_pcm.clear();
            state.mix_pos = 0;
        }
    }

    let mut value = clips_value(&store, playing_id.as_deref());
    value["clip"] = serde_json::to_value(&clip).unwrap_or(Value::Null);
    value["updated"] = json!(true);
    value["playing"] = json!(is_playing);
    Ok(value)
}

fn decode_clip_pcm(path: &Path) -> Option<Vec<f32>> {
    let file = std::fs::File::open(path).ok()?;
    let decoder = rodio::Decoder::try_from(file).ok()?;
    let channels = decoder.channels().get() as usize;
    let max_frames = 48_000 * 60;
    let mut frames = Vec::new();
    for (index, sample) in decoder.enumerate() {
        let slot = index / channels;
        if slot >= max_frames {
            break;
        }
        if index % channels == 0 {
            frames.push(sample);
        } else if let Some(last) = frames.last_mut() {
            *last += sample;
        }
    }
    if channels > 1 {
        let scale = 1.0 / channels as f32;
        for sample in &mut frames {
            *sample *= scale;
        }
    }
    Some(frames)
}

fn spawn_monitor(path: PathBuf, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        crate::audio_thread::protect_current_audio_thread();
        let Ok(file) = std::fs::File::open(&path) else {
            return;
        };
        let Ok(decoder) = rodio::Decoder::try_from(file) else {
            return;
        };
        let Ok(mut sink) = rodio::DeviceSinkBuilder::open_default_sink() else {
            return;
        };
        sink.log_on_drop(false);
        let player = rodio::Player::connect_new(sink.mixer());
        player.set_volume(0.9);
        player.append(decoder);
        loop {
            if stop.load(Ordering::SeqCst) || player.empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        player.stop();
    });
}

/// `POST /api/tuning/soundboard/play`。
pub fn play_soundboard_clip(root: &Path, body: &Value) -> Result<Value, String> {
    let clip_id = get_str(body, &["clipId", "clip_id", "id"]).unwrap_or_default();
    if clip_id.trim().is_empty() {
        return Err("缺少 clipId".to_string());
    }
    let store = load_soundboard(root);
    let clip = store
        .clips
        .iter()
        .find(|clip| clip.id == clip_id.trim())
        .ok_or_else(|| format!("没有这个音效：{clip_id}"))?;
    let monitor_local =
        get_bool(body, &["monitorLocal", "monitor_local"]).unwrap_or(clip.monitor_local);
    let send_to_mic =
        get_bool(body, &["sendToMic", "send_to_mic"]).unwrap_or(clip.send_to_mic);
    let path = PathBuf::from(&clip.path);

    // 先停掉上一条（如果还在响）。
    {
        let mut state = lock_runtime();
        if let Some(flag) = state.stop_flag.take() {
            flag.store(true, Ordering::SeqCst);
        }
        state.playing_clip = Some(clip.id.clone());
        state.mix_pcm.clear();
        state.mix_pos = 0;
        state.mix_gain_db = clip.gain_db;
    }

    let stop = Arc::new(AtomicBool::new(false));
    if monitor_local {
        spawn_monitor(path.clone(), stop.clone());
    }
    if send_to_mic {
        if let Some(pcm) = decode_clip_pcm(&path) {
            let mut state = lock_runtime();
            state.mix_pcm = pcm;
            state.mix_pos = 0;
        }
    }
    {
        let mut state = lock_runtime();
        state.stop_flag = Some(stop);
    }

    Ok(json!({
        "ok": true,
        "playing": true,
        "clipId": clip.id,
        "clip_id": clip.id,
        "monitorLocal": monitor_local,
        "monitor_local": monitor_local,
        "sendToMic": send_to_mic,
        "send_to_mic": send_to_mic,
        "gainDb": clip.gain_db,
    }))
}

/// `POST /api/tuning/soundboard/stop`。
pub fn stop_soundboard(root: &Path) -> Value {
    let mut state = lock_runtime();
    if let Some(flag) = state.stop_flag.take() {
        flag.store(true, Ordering::SeqCst);
    }
    let stopped = state.playing_clip.take();
    state.mix_pcm.clear();
    state.mix_pos = 0;
    let _ = root;
    json!({
        "ok": true,
        "stopped": stopped.is_some(),
        "clipId": stopped,
        "clip_id": stopped,
        "playing": false,
    })
}

/// 软限幅拐点：以下原样通过，以上用 tanh 压进 (−1, 1)，防止「人声 + 音乐」叠加削波。
const SOFT_LIMIT_KNEE: f32 = 0.8;

/// 软限幅：`|x| ≤ 0.8` 完全不改（人声原样），超过后平滑压进 ±1.0。
fn soft_limit(sample: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    let magnitude = sample.abs();
    if magnitude <= SOFT_LIMIT_KNEE {
        return sample;
    }
    let span = 1.0 - SOFT_LIMIT_KNEE;
    let compressed = SOFT_LIMIT_KNEE + span * ((magnitude - SOFT_LIMIT_KNEE) / span).tanh();
    if sample.is_sign_negative() {
        -compressed
    } else {
        compressed
    }
}

/// 游戏语音模式下的线性混音系数：`clip 增益（dB） × mixer_master_volume`。
///
/// `isolated`（默认，纯净隔离）恒为 `0.0` —— 音效板 / 音乐一律不进入虚拟麦输出流，
/// 只剩本地监听；只有 `mixer`（音量合成器式混音注入）才真的按总音量缩放混入。
pub fn effective_mix_linear(gain_db: f32, master_volume: f32, mode: &str) -> f32 {
    if normalize_game_voice_mode(mode) != GAME_VOICE_MODE_MIXER {
        return 0.0;
    }
    let gain = if gain_db.is_finite() {
        gain_db.clamp(-24.0, 24.0)
    } else {
        0.0
    };
    let master = if master_volume.is_finite() {
        master_volume.clamp(0.0, MAX_MIXER_MASTER_VOLUME)
    } else {
        0.0
    };
    10.0_f32.powf(gain / 20.0) * master
}

/// 纯函数：把 `pcm[*pos..]` 按模式 / 增益 / 总音量混进 `output` 并推进游标。
///
/// 线性系数为 0（`isolated` 或总音量 0）时**一个样本都不碰**、游标也不动 ——
/// 这样切回 `mixer` 还能接着播，而不是被静默吃掉。
fn mix_clip_into(
    pcm: &[f32],
    pos: &mut usize,
    output: &mut [f32],
    gain_db: f32,
    master_volume: f32,
    mode: &str,
) {
    let linear = effective_mix_linear(gain_db, master_volume, mode);
    if linear == 0.0 || pcm.is_empty() {
        return;
    }
    for sample in output.iter_mut() {
        if *pos >= pcm.len() {
            break;
        }
        *sample = soft_limit(*sample + pcm[*pos] * linear);
        *pos += 1;
    }
}

/// 实时麦道每块 PCM 处理前调用：把当前生效的 `game_voice_mode` /
/// `mixer_master_volume` 同步进运行时，并返回本块要用的混音增益（dB）。
///
/// 单一写入方：模式只由 `engine_loop`（按配置快照）推下来，`mix_soundboard_into`
/// 只读它，避免两处各判一次模式产生分歧。
pub(super) fn apply_game_voice_mode(mode: &str, master_volume: f32) -> f32 {
    let master = if master_volume.is_finite() {
        master_volume.clamp(0.0, MAX_MIXER_MASTER_VOLUME)
    } else {
        0.0
    };
    let mut state = lock_runtime();
    state.mic_mix_allowed = normalize_game_voice_mode(mode) == GAME_VOICE_MODE_MIXER;
    state.mixer_master_volume = master;
    state.mix_gain_db
}

/// 麦克风桥的音频回调可调用：把正在发送到麦克风的音效混进输出缓冲。
///
/// 纯净隔离（`isolated`）下是彻底的 no-op：既不叠加也不推进游标，队友只会听到人声。
/// `mixer` 下按 `clip_gain × mixer_master_volume` 混入并做软限幅。
pub fn mix_soundboard_into(root: &Path, output: &mut [f32], gain: f32) {
    let _ = root;
    let state = &mut *lock_runtime();
    if state.mix_pcm.is_empty() || state.mix_pos >= state.mix_pcm.len() {
        return;
    }
    let mode = if state.mic_mix_allowed {
        GAME_VOICE_MODE_MIXER
    } else {
        GAME_VOICE_MODE_ISOLATED
    };
    let master = state.mixer_master_volume;
    mix_clip_into(&state.mix_pcm, &mut state.mix_pos, output, gain, master, mode);
    if state.mix_pos >= state.mix_pcm.len() {
        state.mix_pcm.clear();
        state.mix_pos = 0;
    }
}

/// 给 `list_audio_sessions` 用的片段快照（带 `playing` 标记，供音量合成器视图渲染）。
pub(super) fn session_clips_value(root: &Path) -> Vec<Value> {
    let store = load_soundboard(root);
    let playing = lock_runtime().playing_clip.clone();
    store
        .clips
        .iter()
        .map(|clip| {
            let is_playing = playing.as_deref() == Some(clip.id.as_str());
            json!({
                "id": clip.id,
                "name": clip.name,
                "path": clip.path,
                "gainDb": clip.gain_db,
                "gain_db": clip.gain_db,
                "sendToMic": clip.send_to_mic,
                "send_to_mic": clip.send_to_mic,
                "monitorLocal": clip.monitor_local,
                "monitor_local": clip.monitor_local,
                "playing": is_playing,
            })
        })
        .collect()
}

#[cfg(test)]
mod game_voice_mix_tests {
    use super::*;

    #[test]
    fn isolated_mode_blocks_soundboard_mix_entirely() {
        let pcm = [0.5_f32, -0.5, 0.25, 0.125];
        let mut out = [0.0_f32; 4];
        let mut pos = 0_usize;
        mix_clip_into(&pcm, &mut pos, &mut out, 0.0, 1.0, "isolated");
        assert_eq!(out, [0.0, 0.0, 0.0, 0.0], "isolated 模式下绝不允许任何混入");
        assert_eq!(pos, 0, "isolated 模式下不得推进游标（音效不该被吃掉）");
        assert_eq!(effective_mix_linear(0.0, 1.0, "isolated"), 0.0);
        // 未知模式 / 大小写都归一到 isolated。
        assert_eq!(effective_mix_linear(0.0, 1.0, "turbo"), 0.0);
        assert_eq!(effective_mix_linear(0.0, 1.0, ""), 0.0);
        assert_eq!(effective_mix_linear(0.0, 1.5, "ISOLATED"), 0.0);
    }

    #[test]
    fn mixer_mode_scales_by_master_volume() {
        let pcm = [0.5_f32, -0.5, 0.25, 0.125];
        // 0 dB × 0.5 总音量 ⇒ 每个样本减半。
        let mut out = [0.0_f32; 4];
        let mut pos = 0_usize;
        mix_clip_into(&pcm, &mut pos, &mut out, 0.0, 0.5, "mixer");
        assert!((out[0] - 0.25).abs() < 1e-6);
        assert!((out[1] + 0.25).abs() < 1e-6);
        assert!((out[2] - 0.125).abs() < 1e-6);
        assert!((out[3] - 0.0625).abs() < 1e-6);
        assert_eq!(pos, 4);

        // clip 增益 -6 dB ⇒ ≈0.5012 × 总音量，再乘人声（这里先验证缩放口径）。
        let linear = effective_mix_linear(-6.0, 0.8, "Mixer");
        assert!((linear - 10.0_f32.powf(-6.0 / 20.0) * 0.8).abs() < 1e-6);

        // 总音量 0 时等同于静音：不混入也不推进游标。
        let mut silenced = [0.0_f32; 4];
        let mut pos = 0_usize;
        mix_clip_into(&pcm, &mut pos, &mut silenced, 0.0, 0.0, "mixer");
        assert_eq!(silenced, [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(pos, 0);

        // 越界总音量被夹到 1.5，且叠加人声后仍被软限幅压在 ±1 内（不削波）。
        let mut loud = [0.9_f32; 2];
        let mut pos = 0_usize;
        mix_clip_into(&[1.0_f32, -1.0], &mut pos, &mut loud, 24.0, 9.0, "mixer");
        assert!(loud[0] <= 1.0 && loud[0] > 0.8, "输出必须被软限幅压在 1.0 以内");
        assert!(loud[1] >= -1.0 && loud[1] < -0.8);
    }

    #[test]
    fn runtime_mix_gain_follows_playing_clip_volume() {
        let root = std::env::temp_dir().join(format!(
            "lunac-mix-volume-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        {
            let mut state = lock_runtime();
            state.playing_clip = Some("clip-k".to_string());
            state.mix_gain_db = 0.0;
        }
        assert!(set_clip_mix_volume(&root, "clip-k", -12.0));
        assert!((lock_runtime().mix_gain_db + 12.0).abs() < 1e-6);
        // 没在播的片段不动运行时。
        assert!(!set_clip_mix_volume(&root, "other", 3.0));
        assert!((lock_runtime().mix_gain_db + 12.0).abs() < 1e-6);
        {
            let mut state = lock_runtime();
            state.playing_clip = None;
            state.mix_gain_db = 0.0;
            state.mix_pcm.clear();
            state.mix_pos = 0;
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
