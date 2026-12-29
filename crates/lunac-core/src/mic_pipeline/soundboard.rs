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

#[derive(Default)]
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

/// 麦克风桥的音频回调可调用：把正在发送到麦克风的音效混进输出缓冲。
///
/// 没有桥 / 没有 sendToMic 时是 no-op；有数据时逐样本叠加并推进游标。
pub fn mix_soundboard_into(root: &Path, output: &mut [f32], gain: f32) {
    let _ = root;
    let mut state = lock_runtime();
    if state.mix_pcm.is_empty() || state.mix_pos >= state.mix_pcm.len() {
        return;
    }
    let gain = gain.clamp(-24.0, 24.0);
    let linear = 10.0_f32.powf(gain / 20.0);
    for sample in output.iter_mut() {
        if state.mix_pos >= state.mix_pcm.len() {
            state.mix_pcm.clear();
            state.mix_pos = 0;
            break;
        }
        *sample += state.mix_pcm[state.mix_pos] * linear;
        state.mix_pos += 1;
    }
    if state.mix_pos >= state.mix_pcm.len() {
        state.mix_pcm.clear();
        state.mix_pos = 0;
    }
}
