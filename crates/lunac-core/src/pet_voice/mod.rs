//! 桌宠语音（v1 `app/src-tauri/src/tts_zipvoice.rs` 的**配置层**）。
//!
//! 三个引擎：
//!   · **GPT-SoVITS（gsv.cpp）** —— 合成走本机 HTTP 服务（`server_url` 的 `/tts`），
//!     运行包与模型是外部资产，解压在 `extensions/market/pet/gsv`（或配置里的 `modelDir`）；
//!   · **ZipVoice-Distill (INT8)**（Slice Z1）—— sherpa-onnx 纯 CPU 零样本克隆
//!     （~130 MB、0 显存）：无头 CLI 按需合成，**不需要常驻服务**，资产在
//!     `extensions/market/pet/zipvoice`（或配置里的 `modelDir`）；
//!   · **Edge / 系统语音** —— 免下载兜底。
//!
//! **配置必须能读写**：v1 的 `config/pet-voice.json` 字段（`enabled` / `referenceAudio` /
//! `referenceText` / `numSteps` / `numThreads` / `speed` / `volume`）逐字保留。
//!
//! 纪律：坏 JSON ⇒ 默认值；越界数值夹到区间（v1 `clamped_speed` / `clamped_volume` 同口径）。
//! 服务探测是**非阻塞**的（缓存 + 后台刷新）：UI 线程每次读状态都会走到这里，同步做 TCP
//! 探测会把面板卡住。

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// 语音引擎：GPT-SoVITS（V5 / gsv.cpp HTTP 服务）。
pub const ENGINE_GSV: &str = "gpt_sovits";
/// Slice Z1：ZipVoice-Distill (INT8) —— sherpa-onnx 纯 CPU 零样本克隆
/// （~130 MB，0 显存，无头 CLI 按需合成，无需常驻服务）。
pub const ENGINE_ZIPVOICE: &str = "zipvoice";
/// ZipVoice 默认流匹配步数（蒸馏版 4 步就够；用户显式改过 `numSteps` 才用配置值）。
const ZIPVOICE_STEPS_DEFAULT: i32 = 4;
/// gsv.cpp 默认本地端口（`gsv_server --port 9880`）。
pub const GSV_PORT_DEFAULT: u16 = 9880;
const GSV_SAMPLE_STEPS_DEFAULT: i32 = 4;
const GSV_TEXT_LANG_DEFAULT: &str = "all_zh";

/// 语速区间（与 v1 `SPEED_MIN..=SPEED_MAX` 一致）。
pub const SPEED_MIN: f32 = 0.5;
pub const SPEED_MAX: f32 = 2.0;
/// 音量区间：0 = 静音、1 = 原始（>1 会削顶失真，v1 同口径）。
pub const VOLUME_MIN: f32 = 0.0;
pub const VOLUME_MAX: f32 = 1.0;
/// 流匹配步数 / 后端线程数（v1 缺省 8 / 4）。
const STEPS_DEFAULT: i32 = 8;
const THREADS_DEFAULT: i32 = 4;
const STEPS_RANGE: (i32, i32) = (1, 32);
const THREADS_RANGE: (i32, i32) = (1, 16);

/// v1 `PetVoiceConfig`（字段名与语义逐字一致）。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PetVoiceConfig {
    pub enabled: bool,
    /// 恒为 `gpt_sovits`（CMD-052A：ZipVoice 已下线，历史值在 `normalize` 里归一）。
    #[serde(default = "default_engine")]
    pub engine: String,
    /// GPT-SoVITS / gsv.cpp 的本地 HTTP 地址（`POST /tts`）。
    #[serde(default = "default_server_url")]
    pub server_url: String,
    /// v5turbo 建议 4 步；v5dev 32 步。
    #[serde(default = "default_gsv_steps")]
    pub sample_steps: i32,
    /// 参考音频 / 目标文本的语言：`all_zh` / `all_en` / `auto`。
    #[serde(default = "default_text_lang")]
    pub text_lang: String,
    /// 参考音频绝对路径（空 = 未配置 ⇒ 不朗读）。
    pub reference_audio: String,
    /// 参考音频对应的那句话（`prompt_text`，合成时必需）。
    pub reference_text: String,
    /// 模型 / gsv.cpp 运行包所在目录（空 = `<exe>/Modules/pet/gsv`）。
    #[serde(default)]
    pub model_dir: String,
    /// `vulkan`（默认，独显）或 `cpu`。
    #[serde(default = "default_device")]
    pub device: String,
    /// 打开桌宠插件时自动启动 gsv_server。
    #[serde(default = "yes_bool")]
    pub auto_start: bool,
    /// 「GitHub 下载」按钮打开的地址（用户自己的仓库 / Release）。
    #[serde(default = "default_github_url")]
    pub github_url: String,
    /// 「HuggingFace 下载」按钮打开的地址。
    #[serde(default = "default_hf_url")]
    pub hf_url: String,
    pub num_steps: i32,
    pub num_threads: i32,
    pub speed: f32,
    pub volume: f32,
}

fn default_device() -> String {
    "vulkan".to_string()
}

fn yes_bool() -> bool {
    true
}

fn default_github_url() -> String {
    // Batch 27：`lunac-plugins` 的 releases 里只有旧的 zipvoice 模型，
    // 真正能直接用的 GPT-SoVITS 一体包在 GSV.CPP 的 windows 目录。
    "https://huggingface.co/KakaruHayate/GSV.CPP/tree/main/windows".to_string()
}

/// Batch 30：历史上写进用户 `pet-voice.json` 的旧仓库地址。
/// 盘上已经存了这个值的配置不会被 `serde(default)` 覆盖，只能在 `normalize` 里迁移。
const LEGACY_GITHUB_URL: &str = "https://github.com/LythrumMoon/lunac-plugins/releases";

fn default_hf_url() -> String {
    "https://huggingface.co/KakaruHayate/GSV.CPP".to_string()
}

fn default_engine() -> String {
    ENGINE_GSV.to_string()
}

fn default_server_url() -> String {
    format!("http://127.0.0.1:{GSV_PORT_DEFAULT}")
}

fn default_gsv_steps() -> i32 {
    GSV_SAMPLE_STEPS_DEFAULT
}

fn default_text_lang() -> String {
    GSV_TEXT_LANG_DEFAULT.to_string()
}

impl Default for PetVoiceConfig {
    fn default() -> Self {
        Self {
            // v1 缺省 true：资产与参考音频齐备就自动生效。
            enabled: true,
            engine: default_engine(),
            server_url: default_server_url(),
            sample_steps: default_gsv_steps(),
            text_lang: default_text_lang(),
            reference_audio: String::new(),
            reference_text: String::new(),
            model_dir: String::new(),
            device: default_device(),
            auto_start: true,
            github_url: default_github_url(),
            hf_url: default_hf_url(),
            num_steps: STEPS_DEFAULT,
            num_threads: THREADS_DEFAULT,
            speed: 1.0,
            volume: 1.0,
        }
    }
}

impl PetVoiceConfig {
    fn normalize(mut self) -> Self {
        // ZipVoice-Distill / Edge 免下载语音各有别名；其余（含旧面板的 `gpt-sovits`）归一为 `gpt_sovits`。
        self.engine = match self.engine.trim().to_ascii_lowercase().as_str() {
            "zipvoice" | "zipvoice-distill" | "zipvoice_distill" => ENGINE_ZIPVOICE.to_string(),
            "edge-tts" | "edge_tts" | "edge" => "edge-tts".to_string(),
            _ => ENGINE_GSV.to_string(),
        };
        self.server_url = self.server_url.trim().trim_end_matches('/').to_string();
        if self.server_url.is_empty() {
            self.server_url = default_server_url();
        }
        self.text_lang = match self.text_lang.trim() {
            "all_en" => "all_en".to_string(),
            "auto" => "auto".to_string(),
            _ => GSV_TEXT_LANG_DEFAULT.to_string(),
        };
        self.sample_steps = clamp_int(self.sample_steps, (1, 32), GSV_SAMPLE_STEPS_DEFAULT);
        self.reference_audio = self.reference_audio.trim().to_string();
        self.reference_text = self.reference_text.trim().to_string();
        self.model_dir = self.model_dir.trim().to_string();
        self.device = match self.device.trim().to_ascii_lowercase().as_str() {
            "cpu" => "cpu".to_string(),
            _ => "vulkan".to_string(),
        };
        // 空值或历史遗留的旧仓库地址 ⇒ 迁移到新的默认下载页。
        if self.github_url.trim().is_empty()
            || self
                .github_url
                .trim()
                .trim_end_matches('/')
                .eq_ignore_ascii_case(LEGACY_GITHUB_URL)
        {
            self.github_url = default_github_url();
        }
        if self.hf_url.trim().is_empty() {
            self.hf_url = default_hf_url();
        }
        self.num_steps = clamp_int(self.num_steps, STEPS_RANGE, STEPS_DEFAULT);
        self.num_threads = clamp_int(self.num_threads, THREADS_RANGE, THREADS_DEFAULT);
        self.speed = if self.speed.is_finite() {
            self.speed.clamp(SPEED_MIN, SPEED_MAX)
        } else {
            1.0
        };
        self.volume = if self.volume.is_finite() {
            self.volume.clamp(VOLUME_MIN, VOLUME_MAX)
        } else {
            1.0
        };
        self
    }
}

fn clamp_int(value: i32, range: (i32, i32), fallback: i32) -> i32 {
    if value <= 0 {
        return fallback;
    }
    value.clamp(range.0, range.1)
}

/// f32 → 两位小数的 JSON 数值：`1.6f32` 直接序列化会变成 `1.600000023841858`，
/// 面板拉条 / 数字框会显示一长串尾数。
fn round2(value: f32) -> f64 {
    ((value as f64) * 100.0).round() / 100.0
}

/// 配置落点：`<exe 根>\config\pet-voice.json`（与 v1 同一个文件）。
pub fn config_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "pet", "pet-voice.json")
}

pub fn load(root: &Path) -> PetVoiceConfig {
    match std::fs::read_to_string(config_path(root)) {
        Ok(text) => parse(&text),
        Err(_) => PetVoiceConfig::default(),
    }
}

pub fn parse(text: &str) -> PetVoiceConfig {
    serde_json::from_str::<PetVoiceConfig>(text)
        .map(PetVoiceConfig::normalize)
        .unwrap_or_default()
}

pub fn save(root: &Path, config: &PetVoiceConfig) -> Result<(), String> {
    let path = config_path(root);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建 config 目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(config)
        .map_err(|e| format!("序列化语音配置失败：{e}"))?;
    // 落盘也走「临时文件 + rename」：`set_json` 是 UI 每次改动都会调的路径，
    // 直接 `fs::write` 一旦被崩溃打断就是一个空/半截 JSON，下次读配置会把
    // 用户的参考音色、模型目录、语速音量一起丢掉。
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &text).map_err(|e| format!("写 config/pet-voice.json 失败：{e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("替换 config/pet-voice.json 失败：{e}")
    })
}

// ══════════════════════════════════════════════════════════════════
//  运行包 / 模型体检（只认 gsv.cpp 那一套；CMD-052A 删除了 ZipVoice 资产层）
// ══════════════════════════════════════════════════════════════════


mod control;
mod download;
mod runtime;
mod synth;

#[cfg(test)]
mod tests;

pub use control::stop_speaking;
pub use download::*;
pub use runtime::*;
pub use synth::*;

fn server_reachable(url: &str) -> bool {
    use std::net::{TcpStream, ToSocketAddrs};
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let port = parsed.port_or_known_default().unwrap_or(80);
    let Ok(addrs) = (host, port).to_socket_addrs() else {
        return false;
    };
    addrs.into_iter().any(|addr| {
        TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
    })
}

/// 探测结果的缓存有效期。UI 每次 `set_json` / `status_json` 都会问一次，
/// 而真正探测要建 TCP；15 秒的陈旧度对「服务起没起」这个判断完全够用。
const PROBE_TTL: Duration = Duration::from_secs(15);

/// 一次探测的结果 + 时间戳。
#[derive(Clone)]
struct ProbeCache {
    url: String,
    ready: bool,
    at: std::time::Instant,
}

fn probe_cache() -> &'static Mutex<Option<ProbeCache>> {
    static CACHE: OnceLock<Mutex<Option<ProbeCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// 是否已经有一个后台探测在跑（去重，别每次调用都 spawn 一个线程）。
static PROBING: AtomicBool = AtomicBool::new(false);

/// **非阻塞**的服务可达性判断（给 UI 线程用）。
///
/// 返回值可能是「上一次探测的结论」（最多 [`PROBE_TTL`] 之前）；过期就起一个后台
/// 线程去刷新，绝不在这里等 TCP。
fn server_ready_cached(url: &str) -> bool {
    if let Some(cache) = probe_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        if cache.url == url && cache.at.elapsed() < PROBE_TTL {
            return cache.ready;
        }
    }
    // 需要刷新：只让一个线程去探（重复 spawn 只是白花线程）。
    if !PROBING.swap(true, Ordering::SeqCst) {
        let url = url.to_string();
        std::thread::spawn(move || {
            let ready = server_reachable(&url);
            if let Ok(mut guard) = probe_cache().lock() {
                *guard = Some(ProbeCache {
                    url,
                    ready,
                    at: std::time::Instant::now(),
                });
            }
            PROBING.store(false, Ordering::SeqCst);
        });
    }
    // 本次先用旧结论（没有就是「未连通」这个保守值）。
    // **URL 必须匹配**：换了服务地址后，上一个地址的 `ready=true` 不能沿用到新地址，
    // 否则状态面板会对着一个没起来的服务显示「已连通」（测试里也会串态）。
    probe_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|cache| cache.ready && cache.url == url)
        .unwrap_or(false)
}
