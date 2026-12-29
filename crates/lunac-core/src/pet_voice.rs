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

/// GPT-SoVITS 运行包 / 模型目录：用户可整目录替换（配置里的 `modelDir`）。
///
/// 未配置时按顺序找：`extensions/market/pet/gsv`（新布局）→ `Modules/pet/gsv`
/// （旧安装）→ `plugins/pet/gsv`；三处都不存在时返回新布局路径（报错信息才指向对的地方）。
pub fn model_dir(root: &Path, config: &PetVoiceConfig) -> PathBuf {
    let configured = config.model_dir.trim();
    if !configured.is_empty() {
        return PathBuf::from(configured);
    }
    let primary = crate::paths::plugin_asset(root, "pet", "gsv");
    if primary.exists() {
        return primary;
    }
    let legacy_plugins = root.join("plugins").join("pet").join("gsv");
    if legacy_plugins.exists() {
        return legacy_plugins;
    }
    primary
}

/// ZipVoice-Distill (INT8) 语音包目录：`extensions/market/pet/zipvoice`。
///
/// 配置里的 `modelDir` 是**共用字段**：如果它指向的是 gsv 目录（最后一节是 `gsv`），
/// 说明用户配的是 GPT-SoVITS 的目录，ZipVoice 仍然走自己的默认目录；
/// 只有显式指向别的目录（例如单独放的 ZipVoice 语音包）才使用配置值。
pub fn zipvoice_dir(root: &Path, config: &PetVoiceConfig) -> PathBuf {
    let configured = config.model_dir.trim();
    let points_at_gsv = Path::new(configured)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("gsv"));
    if !configured.is_empty() && !points_at_gsv {
        return PathBuf::from(configured);
    }
    root.join("extensions")
        .join("market")
        .join("pet")
        .join("zipvoice")
}

/// 取路径最后一节的小写形式（模型文件名比对统一大小写）。
fn file_name_lower(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// ZipVoice（sherpa-onnx）运行包 / 模型资产探测结果。
///
/// 与 gsv 不同：ZipVoice 是**无头 CLI 按需合成**，没有常驻服务、也没有 `.gguf`。
#[derive(Clone, Debug, Default)]
pub struct ZipVoiceAssets {
    /// `sherpa-onnx-offline-tts.exe`（或同名的无后缀可执行文件）。
    pub exe: Option<PathBuf>,
    /// 文本编码器：`*encoder*int8*.onnx` 优先，其次 `*encoder*.onnx`。
    pub encoder: Option<PathBuf>,
    /// 流匹配解码器：`*decoder*int8*.onnx` 优先，其次 `*decoder*.onnx`。
    pub decoder: Option<PathBuf>,
    /// 声码器：`*vocos*.onnx` 或 `*vocoder*.onnx`。
    pub vocoder: Option<PathBuf>,
    /// `tokens.txt`。
    pub tokens: Option<PathBuf>,
    /// `lexicon.txt`（可选）。
    pub lexicon: Option<PathBuf>,
    /// `pinyin.raw`（ZipVoice-Distill 自带的就是这个，不是 `lexicon.txt`）。
    #[allow(dead_code)]
    pub pinyin: Option<PathBuf>,
    /// `espeak-ng-data` 目录（可选）。
    pub data_dir: Option<PathBuf>,
    /// `sherpa-onnx-c-api.dll`（Slice S4a）：在就优先走进程内 C API 合成。
    pub c_api_dll: Option<PathBuf>,
}

impl ZipVoiceAssets {
    /// 五个必需资产（exe + encoder + decoder + vocoder + tokens）全部就位才算齐。
    pub fn is_ready(&self) -> bool {
        self.exe.is_some()
            && self.encoder.is_some()
            && self.decoder.is_some()
            && self.vocoder.is_some()
            && self.tokens.is_some()
    }
}

/// 探测 ZipVoice 语音包资产（递归最多 4 层）。
///
/// sherpa-onnx 的 releases 解压后自带一层 `sherpa-onnx-zipvoice-distill-…/` 目录，
/// 所以必须往下找，不能只看根目录。
pub fn detect_zipvoice_assets(dir: &Path) -> ZipVoiceAssets {
    let mut assets = ZipVoiceAssets::default();
    // 每个槽位的当前优先级：0 = 最优（int8 量化权重 / 精确文件名），数值越小越好。
    // 顺序：exe / encoder / decoder / vocoder / tokens。
    let mut ranks = [u8::MAX; 5];
    scan_zipvoice(dir, 4, &mut assets, &mut ranks);
    bind_lexicon_dir(&mut assets);
    assets
}

/// 发现 `lexicon.txt` 后，把 encoder / decoder / vocoder / tokens / espeak-ng-data
/// 绑到 **lexicon.txt 同目录** 的那一份（有就用它）。
///
/// 语音包目录里常年躺着两套资产：新的 INT8 含 lexicon 目录 + 旧的 634 MB 无 lexicon
/// 目录。混着取（lexicon 来自新目录、模型来自旧目录）会让词表与模型对不上，合成出来
/// 是乱码 / 直接失败，所以 lexicon 一旦命中就必须成套绑定。
fn bind_lexicon_dir(assets: &mut ZipVoiceAssets) {
    let Some(dir) = assets
        .lexicon
        .as_ref()
        .and_then(|p| p.parent())
        .map(Path::to_path_buf)
    else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    // encoder / decoder 认 int8 优先；vocoder 认精确文件名 `vocos_24khz.onnx` 优先。
    let mut encoder: Option<(u8, PathBuf)> = None;
    let mut decoder: Option<(u8, PathBuf)> = None;
    let mut vocoder: Option<(u8, PathBuf)> = None;
    let mut tokens: Option<PathBuf> = None;
    let mut data_dir: Option<PathBuf> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = file_name_lower(&path);
        if path.is_dir() {
            if name == "espeak-ng-data" {
                data_dir = Some(path);
            }
            continue;
        }
        if name == "tokens.txt" {
            tokens = Some(path);
            continue;
        }
        if !name.ends_with(".onnx") {
            continue;
        }
        if name.contains("encoder") {
            let rank = if name.contains("int8") { 0 } else { 1 };
            offer_ranked(&mut encoder, rank, path);
        } else if name.contains("decoder") {
            let rank = if name.contains("int8") { 0 } else { 1 };
            offer_ranked(&mut decoder, rank, path);
        } else if name == "vocos_24khz.onnx" {
            offer_ranked(&mut vocoder, 0, path);
        } else if name.contains("vocos") || name.contains("vocoder") {
            offer_ranked(&mut vocoder, 1, path);
        }
    }
    if let Some((_, path)) = encoder {
        assets.encoder = Some(path);
    }
    if let Some((_, path)) = decoder {
        assets.decoder = Some(path);
    }
    if let Some((_, path)) = vocoder {
        assets.vocoder = Some(path);
    }
    if let Some(path) = tokens {
        assets.tokens = Some(path);
    }
    if let Some(path) = data_dir {
        assets.data_dir = Some(path);
    }
}

/// 带权重的候选替换：rank 更小（更优）才覆盖。
fn offer_ranked(slot: &mut Option<(u8, PathBuf)>, rank: u8, path: PathBuf) {
    let better = match slot {
        Some((best, _)) => rank < *best,
        None => true,
    };
    if better {
        *slot = Some((rank, path));
    }
}

fn scan_zipvoice(dir: &Path, depth: u8, assets: &mut ZipVoiceAssets, ranks: &mut [u8; 5]) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = file_name_lower(&path);
        if path.is_dir() {
            if name == "espeak-ng-data" && assets.data_dir.is_none() {
                assets.data_dir = Some(path.clone());
            }
            scan_zipvoice(&path, depth - 1, assets, ranks);
            continue;
        }
        if name == "sherpa-onnx-offline-tts.exe" || name == "sherpa-onnx-offline-tts" {
            offer_asset(&mut assets.exe, &mut ranks[0], path, 0);
            continue;
        }
        if name == "tokens.txt" {
            offer_asset(&mut assets.tokens, &mut ranks[4], path, 0);
            continue;
        }
        if name == "sherpa-onnx-c-api.dll" {
            if assets.c_api_dll.is_none() {
                assets.c_api_dll = Some(path);
            }
            continue;
        }
        if name == "lexicon.txt" {
            if assets.lexicon.is_none() {
                assets.lexicon = Some(path);
            }
            continue;
        }
        if name == "pinyin.raw" {
            if assets.pinyin.is_none() {
                assets.pinyin = Some(path);
            }
            continue;
        }
        if !name.ends_with(".onnx") {
            continue;
        }
        if name.contains("encoder") {
            let rank = if name.contains("int8") { 0 } else { 1 };
            offer_asset(&mut assets.encoder, &mut ranks[1], path, rank);
        } else if name.contains("decoder") {
            let rank = if name.contains("int8") { 0 } else { 1 };
            offer_asset(&mut assets.decoder, &mut ranks[2], path, rank);
        } else if name.contains("vocos") || name.contains("vocoder") {
            offer_asset(&mut assets.vocoder, &mut ranks[3], path, 0);
        }
    }
}

/// 只有候选比已命中的更优（rank 更小）时才替换槽位。
fn offer_asset(slot: &mut Option<PathBuf>, best_rank: &mut u8, path: PathBuf, rank: u8) {
    if rank < *best_rank {
        *best_rank = rank;
        *slot = Some(path);
    }
}

/// 递归数 `.gguf` 模型文件（最多 4 层，避免扫整个磁盘）。
fn count_gguf(dir: &Path, depth: u8) -> usize {
    if depth == 0 {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            total += count_gguf(&path, depth - 1);
        } else if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
        {
            total += 1;
        }
    }
    total
}

/// Slice X1：无头可执行文件探测 —— `<dir>/runtime/gsv/gsv_server.exe` 最优先，
/// 其次 `<dir>/gsv_server.exe`（含同名子目录递归，最多 4 层）。
///
/// 只认 exe：`Start GAG.bat` / `gsv_api_gui.py` 那套会弹第三方蓝白 GUI，只有
/// 整棵目录里一个 exe 都没有时才由 [`find_script`] 兜底。
fn find_headless(dir: &Path, depth: u8) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    let nested = dir.join("runtime").join("gsv").join("gsv_server.exe");
    if nested.is_file() {
        return Some(nested);
    }
    let direct = dir.join("gsv_server.exe");
    if direct.is_file() {
        return Some(direct);
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_headless(&path, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

/// 兜底脚本探测：只有目录里完全没有 `gsv_server.exe` 时才会走到这里。
fn find_script(dir: &Path, depth: u8) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    for name in [
        "start_server.bat",
        "StartServer.bat",
        "start.bat",
        "start.cmd",
        "start-gsv.bat",
        "gsv-server.exe",
        "Start GAG.bat",
        "Start-GAG.bat",
    ] {
        let path = dir.join(name);
        if path.is_file() {
            return Some(path);
        }
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_script(&path, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

/// 找到可启动 gsv 服务的可执行文件 / 脚本：无头 exe 优先，脚本仅作兜底。
fn find_launcher(dir: &Path, depth: u8) -> Option<PathBuf> {
    find_headless(dir, depth).or_else(|| find_script(dir, depth))
}

fn find_models_dir(dir: &Path, depth: u8) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    let models = dir.join("models");
    if models.is_dir() && count_gguf(&models, 2) > 0 {
        return Some(models);
    }
    // 有些整合包把模型放在 `GPT_weights` / `SoVITS_weights` 这一层，不在 `models/`。
    if count_gguf(dir, 2) > 0 {
        return Some(dir.to_path_buf());
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_models_dir(&path, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

// ── 本地完整压缩包检测 ─────────────────────────────────────────────

/// 有效运行包的最小体积：低于 100 MB 的 `.zip` 基本都是中断下载的残片。
const ARCHIVE_MIN_BYTES: u64 = 100 * 1024 * 1024;
/// ZipVoice 的阈值比 GSV 低很多：`sherpa-onnx` 的 Windows 运行库
/// （`sherpa-onnx-v1.13.8-win-x64-shared-MD-Release.tar.bz2`）只有 ~20 MB，
/// 用 100 MB 的阈值会把它当成残片过滤掉。
const ZIPVOICE_ARCHIVE_MIN_BYTES: u64 = 10 * 1024 * 1024;
/// ZIP 中央目录尾标记（EOCD）。
const EOCD_SIGNATURE: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
/// 从文件尾回溯的窗口：ZIP 注释最长 64 KB，EOCD 必落在这段里。
const EOCD_WINDOW: u64 = 64 * 1024;

/// 目录里扫到的完整 `.zip`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceArchive {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
}

/// 末尾 64 KB 内是否有 EOCD 尾标记（`u64` 偏移，> 2 GB 的大包也能定位）。
fn has_eocd(path: &Path, size: u64) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let window = EOCD_WINDOW.min(size);
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    if file.seek(SeekFrom::Start(size - window)).is_err() {
        return false;
    }
    let mut buf = vec![0u8; window as usize];
    let mut read = 0usize;
    while read < buf.len() {
        match file.read(&mut buf[read..]) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(_) => return false,
        }
    }
    buf[..read]
        .windows(EOCD_SIGNATURE.len())
        .any(|w| w == EOCD_SIGNATURE)
}

/// 扫描 `dir` 下的 `*.zip`：体积 > 100 MB 且带 EOCD 尾标记才算完整包，多个候选取最大。
pub fn find_archive(dir: &Path) -> Option<VoiceArchive> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<VoiceArchive> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_zip = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
        if !is_zip {
            continue;
        }
        let Ok(meta) = path.metadata() else {
            continue;
        };
        let bytes = meta.len();
        if bytes <= ARCHIVE_MIN_BYTES || !has_eocd(&path, bytes) {
            continue;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let candidate = VoiceArchive { path, name, bytes };
        let larger = best.as_ref().is_none_or(|cur| candidate.bytes > cur.bytes);
        if larger {
            best = Some(candidate);
        }
    }
    best
}

/// 扫描 `dir` 下的本地 ZipVoice 语音包：`.zip` 要带 EOCD 尾标记，`.tar.bz2`
/// （sherpa-onnx releases 的原始格式）要带 `BZh` 魔数；两者都要求体积 > 10 MB（残片不算）。
pub fn find_zipvoice_archive(dir: &Path) -> Option<VoiceArchive> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<VoiceArchive> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let lower = file_name_lower(&path);
        let is_zip = lower.ends_with(".zip");
        let is_tar_bz2 = lower.ends_with(".tar.bz2")
            || lower.ends_with(".tbz2")
            || lower.ends_with(".tbz");
        if !is_zip && !is_tar_bz2 {
            continue;
        }
        let Ok(meta) = path.metadata() else {
            continue;
        };
        let bytes = meta.len();
        if bytes <= ZIPVOICE_ARCHIVE_MIN_BYTES {
            continue;
        }
        let complete = if is_zip {
            has_eocd(&path, bytes)
        } else {
            has_bz2_magic(&path)
        };
        if !complete {
            continue;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let candidate = VoiceArchive { path, name, bytes };
        let larger = best.as_ref().is_none_or(|cur| candidate.bytes > cur.bytes);
        if larger {
            best = Some(candidate);
        }
    }
    best
}

/// bzip2 文件头魔数 `BZh`（`BZh9` = 900k block size）。
fn has_bz2_magic(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 3];
    file.read_exact(&mut head).is_ok() && &head == b"BZh"
}

/// `.tar.bz2` / `.tbz2` / `.tbz`：ZipVoice 语音包的格式。
fn is_tar_bz2(path: &Path) -> bool {
    let lower = file_name_lower(path);
    lower.ends_with(".tar.bz2") || lower.ends_with(".tbz2") || lower.ends_with(".tbz")
}

/// 用系统 `tar.exe`（Windows 10 1803+ 自带 bsdtar，支持 bzip2）解压 `.tar.bz2`。
fn extract_tar_bz2(archive: &Path, dest: &Path) -> Result<(), String> {
    let mut command = Command::new("tar");
    command
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let status = command
        .status()
        .map_err(|e| format!("启动 tar 解压失败：{e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("tar 解压失败（退出码 {status}）"))
    }
}

/// 后台解压任务（同一时间只跑一个）。
#[derive(Clone, Default)]
struct ExtractJob {
    running: bool,
    name: String,
    total_bytes: u64,
    done_bytes: u64,
    error: Option<String>,
}

fn extract_job() -> &'static Mutex<Option<ExtractJob>> {
    static JOB: OnceLock<Mutex<Option<ExtractJob>>> = OnceLock::new();
    JOB.get_or_init(|| Mutex::new(None))
}

/// 递归统计目录体积（解压进度用；只在任务运行期间调用）。
fn dir_bytes(dir: &Path, depth: u8) -> u64 {
    if depth == 0 {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            total += dir_bytes(&path, depth - 1);
        } else if let Ok(meta) = path.metadata() {
            total += meta.len();
        }
    }
    total
}

/// 后台流式解压大包到 `dest`（16 GiB / 20000 条目上限，足够覆盖 GSV.CPP）。
///
/// 立即返回；进度由 [`status_json`] 的 `extractRunning` / `extractBytes` 回传。
pub fn start_extract(archive: &Path, dest: &Path) -> Result<(), String> {
    let meta = std::fs::metadata(archive).map_err(|e| format!("读取压缩包失败：{e}"))?;
    if !meta.is_file() {
        return Err("所选压缩包文件不存在".to_string());
    }
    {
        let mut guard = extract_job().lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().is_some_and(|job| job.running) {
            return Err("已有解压任务在运行，请稍候".to_string());
        }
        *guard = Some(ExtractJob {
            running: true,
            name: archive
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
            total_bytes: meta.len(),
            done_bytes: 0,
            error: None,
        });
    }
    let archive = archive.to_path_buf();
    let dest = dest.to_path_buf();
    std::thread::spawn(move || {
        let worker_dest = dest.clone();
        let worker = std::thread::spawn(move || -> Result<(), String> {
            // ZipVoice 语音包是 `.tar.bz2`（sherpa-onnx releases 原始格式），
            // zip 解压器吃不了：交给系统 `tar.exe`。
            if is_tar_bz2(&archive) {
                return extract_tar_bz2(&archive, &worker_dest);
            }
            let file = std::fs::File::open(&archive)
                .map_err(|e| format!("打开压缩包失败：{e}"))?;
            crate::plugin_market::extract_zip(
                std::io::BufReader::new(file),
                &worker_dest,
                crate::plugin_market::MAX_DEP_EXTRACT_BYTES,
                crate::plugin_market::MAX_DEP_EXTRACT_ENTRIES,
            )
        });
        // 解压期间每 500 ms 量一次目标目录体积，给状态端点报进度。
        while !worker.is_finished() {
            std::thread::sleep(Duration::from_millis(500));
            let done = dir_bytes(&dest, 6);
            if let Some(job) = extract_job()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_mut()
            {
                job.done_bytes = done;
            }
        }
        let result = worker
            .join()
            .unwrap_or_else(|_| Err("解压线程异常退出".to_string()));
        let mut guard = extract_job().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = guard.as_mut() {
            job.running = false;
            job.error = result.err();
        }
    });
    Ok(())
}

/// 当前解压任务快照 `(running, name, totalBytes, doneBytes, error)`。
fn extract_snapshot() -> (bool, String, u64, u64, Option<String>) {
    let guard = extract_job().lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some(job) => (
            job.running,
            job.name.clone(),
            job.total_bytes,
            job.done_bytes,
            job.error.clone(),
        ),
        None => (false, String::new(), 0, 0, None),
    }
}

fn url_port(url: &str) -> u16 {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.port_or_known_default())
        .unwrap_or(GSV_PORT_DEFAULT)
}

/// 文本 sidecar 端口（`runtime/frontend/text_sidecar.py`，g2pw / bert）。
const GSV_SIDECAR_PORT: u16 = 9881;

/// sidecar 资产子目录：`<dir>/runtime/models/<sub>` 优先，其次 `<dir>/runtime/<sub>`。
fn sidecar_asset(dir: &Path, sub: &str) -> PathBuf {
    let runtime = dir.join("runtime");
    let under_models = runtime.join("models").join(sub);
    if under_models.exists() {
        return under_models;
    }
    let direct = runtime.join(sub);
    if direct.exists() {
        return direct;
    }
    under_models
}

/// 无头拉起文本 sidecar（`CREATE_NO_WINDOW`，端口 9881）：`pythonw.exe` 优先。
///
/// 资产缺失 / 拉起失败一律返回 `None` —— sidecar 缺席时 gsv 服务自己会回落，
/// 绝不能因为它把整个语音启动路径拖死。
fn spawn_sidecar(dir: &Path) -> Option<Child> {
    let runtime = dir.join("runtime");
    let script = runtime.join("frontend").join("text_sidecar.py");
    if !script.is_file() {
        return None;
    }
    let python = ["pythonw.exe", "python.exe"]
        .iter()
        .map(|name| runtime.join("python").join(name))
        .find(|path| path.is_file())?;
    let mut command = Command::new(python);
    command
        .arg(&script)
        .arg("--port")
        .arg(GSV_SIDECAR_PORT.to_string())
        .env("GSV_G2PW_MODEL", sidecar_asset(dir, "G2PWModel"))
        .env("GSV_BERT_DIR", sidecar_asset(dir, "bert"))
        .env("NLTK_DATA", sidecar_asset(dir, "nltk_data"))
        .env("GSV_FAST_LANGDETECT", "1")
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let child = command.spawn().ok()?;
    crate::child_job::assign(&child);
    Some(child)
}

/// 一组由本进程拉起的 gsv 子进程（无头 `gsv_server.exe` + 可选文本 sidecar）。
struct RunningService {
    dir: PathBuf,
    children: Vec<Child>,
}

/// 进程内唯一的 gsv 服务子进程（脚本启动时子进程树由 Job Object 兜底回收）。
fn service_slot() -> &'static Mutex<Option<RunningService>> {
    static SLOT: OnceLock<Mutex<Option<RunningService>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// 打开桌宠 / 点「启动服务」时调用：已有服务直接复用，否则后台拉起并等端口。
///
/// 立即返回 `{ok, queued|already, error}`；真正的等待在后台线程里，避免堵 UI。
pub fn start_service_json(root: &Path) -> String {
    let config = load(root);
    let dir = model_dir(root, &config);
    // 顺手清掉上次会话遗留的朗读 wav（这里一定会被「打开桌宠」路径走到）。
    let _ = purge_temp_wavs(root);
    if server_reachable(&config.server_url) {
        return serde_json::json!({ "ok": true, "already": true }).to_string();
    }
    if !dir.is_dir() {
        return serde_json::json!({
            "ok": false,
            "error": format!("资产目录不存在：{}（先点 GitHub / HuggingFace 下载并解压）", dir.display()),
        })
        .to_string();
    }
    let Some(launcher) = find_launcher(&dir, 4) else {
        return serde_json::json!({
            "ok": false,
            "error": format!("目录里没找到 Start GAG.bat / gsv_server.exe：{}", dir.display()),
        })
        .to_string();
    };
    let mut slot = match service_slot().lock() {
        Ok(slot) => slot,
        Err(_) => {
            return serde_json::json!({ "ok": false, "error": "服务进程锁不可用" }).to_string()
        }
    };
    if let Some(running) = slot.as_mut() {
        let alive = running
            .children
            .iter_mut()
            .any(|child| child.try_wait().ok().flatten().is_none());
        if alive && running.dir == dir {
            return serde_json::json!({ "ok": true, "already": true }).to_string();
        }
        for child in running.children.iter_mut().rev() {
            let _ = child.kill();
            let _ = child.wait();
        }
        *slot = None;
    }

    let is_bat = launcher
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd"));
    // X1：命中无头 `gsv_server.exe`（尤其是 `<dir>/runtime/gsv/gsv_server.exe`）时
    // 直接自己拉起服务 + 文本 sidecar —— 不再借道 `Start GAG.bat` / `gsv_api_gui.py`
    // 那套第三方蓝白 GUI（会弹别人的窗口）。
    let headless = !is_bat
        && launcher
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("gsv_server.exe"));
    let port = url_port(&config.server_url);
    let mut children: Vec<Child> = Vec::new();
    if headless {
        if let Some(sidecar) = spawn_sidecar(&dir) {
            children.push(sidecar);
        }
    }
    let mut command = if is_bat {
        let mut cmd = Command::new("cmd");
        cmd.arg("/C").arg(&launcher);
        cmd
    } else {
        let mut cmd = Command::new(&launcher);
        let models = find_models_dir(&dir, 4).or_else(|| {
            let runtime_models = dir.join("runtime").join("models");
            runtime_models.is_dir().then_some(runtime_models)
        });
        if let Some(models) = models {
            cmd.arg("--models").arg(models);
        }
        cmd.arg("--device").arg(&config.device);
        cmd.arg("--port").arg(port.to_string());
        if headless {
            cmd.arg("--sidecar")
                .arg(format!("127.0.0.1:{GSV_SIDECAR_PORT}"));
            cmd.arg("--parent-pid").arg(std::process::id().to_string());
            let ref_audio = config.reference_audio.trim();
            if !ref_audio.is_empty() {
                if let Some(parent) = Path::new(ref_audio).parent() {
                    if !parent.as_os_str().is_empty() {
                        cmd.arg("--allow-path").arg(parent);
                    }
                }
            }
        }
        cmd
    };
    command
        .current_dir(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let child = match command.spawn() {
        Ok(child) => child,
        Err(reason) => {
            for mut spawned in children {
                let _ = spawned.kill();
                let _ = spawned.wait();
            }
            return serde_json::json!({
                "ok": false,
                "error": format!("启动 gsv 服务失败：{reason}"),
            })
            .to_string()
        }
    };
    crate::child_job::assign(&child);
    children.push(child);
    *slot = Some(RunningService {
        dir: dir.clone(),
        children,
    });

    let url = config.server_url.clone();
    std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(45);
        while std::time::Instant::now() < deadline {
            if server_reachable(&url) {
                crate::log::info(format!("[pet-tts] gsv 服务已启动：{url}"));
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        crate::log::warn(format!("[pet-tts] gsv 服务 45 秒内未就绪：{url}"));
    });
    serde_json::json!({ "ok": true, "queued": true }).to_string()
}

/// 停掉由本进程启动的 gsv 服务（换模型目录时调用；外部启动的服务不受影响）。
pub fn stop_service_json() -> String {
    let Ok(mut slot) = service_slot().lock() else {
        return serde_json::json!({ "ok": false, "error": "服务进程锁不可用" }).to_string();
    };
    if let Some(mut running) = slot.take() {
        // 逆序收：先停 gsv_server，再停它拉起的文本 sidecar。
        for child in running.children.iter_mut().rev() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    serde_json::json!({ "ok": true }).to_string()
}

/// Edge / 系统语音的状态：免下载、免服务，永远「就绪」。
fn edge_status_json(root: &Path, config: &PetVoiceConfig) -> String {
    let asset_dir = model_dir(root, config);
    serde_json::json!({
        "enabled": config.enabled,
        "engine": config.engine,
        "serverUrl": config.server_url,
        "sampleSteps": config.sample_steps,
        "textLang": config.text_lang,
        "modelDir": asset_dir.display().to_string(),
        "modelFiles": 0,
        "device": config.device,
        "autoStart": config.auto_start,
        "githubUrl": config.github_url,
        "hfUrl": config.hf_url,
        "referenceAudio": config.reference_audio,
        "referenceText": config.reference_text,
        "numSteps": config.num_steps,
        "numThreads": config.num_threads,
        "speed": round2(config.speed),
        "volume": round2(config.volume),
        "assetsReady": true,
        "serverReady": true,
        "assetDir": asset_dir.display().to_string(),
        "archiveReady": false,
        "archivePath": "",
        "archiveName": "",
        "archiveBytes": 0,
        "extractRunning": false,
        "extractName": "",
        "extractTotalBytes": 0,
        "extractBytes": 0,
        "extractError": "",
        "missingAssets": Vec::<String>::new(),
        "speedMin": SPEED_MIN,
        "speedMax": SPEED_MAX,
        "volumeMin": VOLUME_MIN,
        "volumeMax": VOLUME_MAX,
        "reason": "ready",
        "reasonText": "Edge / 系统语音免下载，开箱即用。",
        "canSpeak": config.enabled,
        "path": config_path(root).display().to_string(),
    })
    .to_string()
}

/// ZipVoice-Distill (INT8) 的状态：资产 = exe + encoder + decoder + vocoder + tokens。
///
/// 无头 CLI 按需合成，**没有常驻服务** ⇒ `serverReady` 直接跟 `assetsReady` 走。
fn zipvoice_status_json(root: &Path, config: &PetVoiceConfig) -> String {
    let zv_dir = zipvoice_dir(root, config);
    let assets = detect_zipvoice_assets(&zv_dir);
    let assets_ready = assets.is_ready();
    let server_ready = assets_ready;
    let reference_file_ready =
        !config.reference_audio.is_empty() && Path::new(&config.reference_audio).is_file();
    let archive = if assets_ready {
        None
    } else {
        find_zipvoice_archive(&zv_dir)
    };
    let (extracting, extract_name, extract_total, extract_done, extract_error) = extract_snapshot();
    // 模型四个文件已齐、只差 `sherpa-onnx-offline-tts.exe` ⇒ 单独一句提示，
    // 不然用户会以为 130 MB 模型白下了。
    let only_runtime_missing = assets.exe.is_none()
        && assets.encoder.is_some()
        && assets.decoder.is_some()
        && assets.vocoder.is_some()
        && assets.tokens.is_some();
    let (reason, reason_text) = if !assets_ready && only_runtime_missing {
        (
            "model_missing",
            "模型已就绪，缺少 sherpa-onnx 运行库（约 20 MB），点一键下载即可自动补齐。".to_string(),
        )
    } else if !assets_ready {
        (
            "model_missing",
            format!(
                "ZipVoice 语音包还没就绪：{}。点「一键下载」获取约 130 MB 的 ZipVoice-Distill INT8 语音包（0 显存 · 纯 CPU）。",
                zv_dir.display()
            ),
        )
    } else if config.reference_audio.is_empty() {
        (
            "no_reference",
            "语音包已就绪，还没导入参考音色（3~10 秒录音 + 对应的那句话）。".to_string(),
        )
    } else if !reference_file_ready {
        (
            "reference_missing",
            format!("参考音频文件不存在：{}", config.reference_audio),
        )
    } else if config.reference_text.is_empty() {
        (
            "no_reference_text",
            "请填写参考录音里说的那句话（prompt_text，ZipVoice 零样本克隆必需）。".to_string(),
        )
    } else {
        (
            "ready",
            "ZipVoice-Distill 已就绪，纯 CPU 合成，可以试听。".to_string(),
        )
    };
    let can_speak = config.enabled
        && assets_ready
        && reference_file_ready
        && !config.reference_text.is_empty();
    let mut missing: Vec<String> = Vec::new();
    if !assets_ready {
        if assets.exe.is_none() {
            missing.push("sherpa-onnx-offline-tts 可执行文件".to_string());
        }
        if assets.encoder.is_none() {
            missing.push("encoder 模型（*encoder*.onnx）".to_string());
        }
        if assets.decoder.is_none() {
            missing.push("decoder 模型（*decoder*.onnx）".to_string());
        }
        if assets.vocoder.is_none() {
            missing.push("vocoder 模型（*vocos*.onnx）".to_string());
        }
        if assets.tokens.is_none() {
            missing.push("tokens.txt".to_string());
        }
    }
    serde_json::json!({
        "enabled": config.enabled,
        "engine": config.engine,
        "serverUrl": config.server_url,
        "sampleSteps": config.sample_steps,
        "textLang": config.text_lang,
        "modelDir": zv_dir.display().to_string(),
        "modelFiles": 0,
        "device": config.device,
        "autoStart": config.auto_start,
        "githubUrl": config.github_url,
        "hfUrl": config.hf_url,
        "referenceAudio": config.reference_audio,
        "referenceText": config.reference_text,
        "numSteps": config.num_steps,
        "numThreads": config.num_threads,
        "speed": round2(config.speed),
        "volume": round2(config.volume),
        "assetsReady": assets_ready,
        "serverReady": server_ready,
        "assetDir": zv_dir.display().to_string(),
        "archiveReady": archive.is_some(),
        "archivePath": archive
            .as_ref()
            .map(|a| a.path.display().to_string())
            .unwrap_or_default(),
        "archiveName": archive.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
        "archiveBytes": archive.as_ref().map(|a| a.bytes).unwrap_or(0),
        "extractRunning": extracting,
        "extractName": extract_name,
        "extractTotalBytes": extract_total,
        "extractBytes": extract_done,
        "extractError": extract_error.unwrap_or_default(),
        "missingAssets": missing,
        "speedMin": SPEED_MIN,
        "speedMax": SPEED_MAX,
        "volumeMin": VOLUME_MIN,
        "volumeMax": VOLUME_MAX,
        "reason": reason,
        "reasonText": reason_text,
        "canSpeak": can_speak,
        "path": config_path(root).display().to_string(),
    })
    .to_string()
}

/// 给面板的状态：配置 + 运行包/模型体检 + **一句人话的原因**。
///
/// 三个引擎各走一条腿：ZipVoice（无头 CLI）/ Edge（免下载）/ GPT-SoVITS（HTTP 服务）。
pub fn status_json(root: &Path) -> String {
    let config = load(root);
    if config.engine == ENGINE_ZIPVOICE {
        return zipvoice_status_json(root, &config);
    }
    if config.engine == "edge-tts" {
        return edge_status_json(root, &config);
    }
    let gsv_dir = model_dir(root, &config);
    let model_files = count_gguf(&gsv_dir, 4);
    let model_ready = find_launcher(&gsv_dir, 4).is_some() && model_files > 0;
    // 非阻塞（P2）：UI 线程每次读状态都会走到这里，不能同步做 TCP 探测。
    // 缓存过期时由后台线程刷新，本次先用上一次的结论（见 `server_ready_cached`）。
    let server_ready = server_ready_cached(&config.server_url);
    let reference_file_ready =
        !config.reference_audio.is_empty() && Path::new(&config.reference_audio).is_file();
    // 运行包还没就绪时，扫一遍 gsv 目录下的本地完整 `.zip`（体积 + EOCD 尾标记）。
    let archive = if model_ready {
        None
    } else {
        find_archive(&gsv_dir)
    };
    let (extracting, extract_name, extract_total, extract_done, extract_error) = extract_snapshot();
    let (reason, reason_text) = if !model_ready {
        (
            "model_missing",
            format!(
                "资产目录里没找到运行包或模型：{}。点 GitHub / HuggingFace 下载并解压到这里。",
                gsv_dir.display()
            ),
        )
    } else if !server_ready {
        (
            "gsv_server_unreachable",
            format!(
                "GPT-SoVITS 服务未连通（{}）。打开桌宠会自动启动；也可点「启动服务」重试。",
                config.server_url
            ),
        )
    } else if config.reference_audio.is_empty() {
        (
            "no_reference",
            "服务已连通，但还没导入参考音色（3~10 秒录音 + 对应的那句话）。".to_string(),
        )
    } else if !reference_file_ready {
        (
            "reference_missing",
            format!("参考音频文件不存在：{}", config.reference_audio),
        )
    } else if config.reference_text.is_empty() {
        (
            "no_reference_text",
            "请填写参考录音里说的那句话（prompt_text，GPT-SoVITS 必需）。".to_string(),
        )
    } else {
        ("ready", "GPT-SoVITS 已就绪，可以试听。".to_string())
    };
    let can_speak = config.enabled
        && model_ready
        && server_ready
        && reference_file_ready
        && !config.reference_text.is_empty();
    serde_json::json!({
        "enabled": config.enabled,
        "engine": config.engine,
        "serverUrl": config.server_url,
        "sampleSteps": config.sample_steps,
        "textLang": config.text_lang,
        "modelDir": gsv_dir.display().to_string(),
        "modelFiles": model_files,
        "device": config.device,
        "autoStart": config.auto_start,
        "githubUrl": config.github_url,
        "hfUrl": config.hf_url,
        "referenceAudio": config.reference_audio,
        "referenceText": config.reference_text,
        "numSteps": config.num_steps,
        "numThreads": config.num_threads,
        "speed": round2(config.speed),
        "volume": round2(config.volume),
        "assetsReady": model_ready,
        "serverReady": server_ready,
        "assetDir": gsv_dir.display().to_string(),
        "archiveReady": archive.is_some(),
        "archivePath": archive
            .as_ref()
            .map(|a| a.path.display().to_string())
            .unwrap_or_default(),
        "archiveName": archive.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
        "archiveBytes": archive.as_ref().map(|a| a.bytes).unwrap_or(0),
        "extractRunning": extracting,
        "extractName": extract_name,
        "extractTotalBytes": extract_total,
        "extractBytes": extract_done,
        "extractError": extract_error.unwrap_or_default(),
        "missingAssets": if !model_ready {
            vec![format!(
                "{} 下缺少 gsv_server/Start 脚本或 .gguf 模型",
                gsv_dir.display()
            )]
        } else if !server_ready {
            vec!["gsv_server (HTTP 未连通)".to_string()]
        } else {
            Vec::<String>::new()
        },
        "speedMin": SPEED_MIN,
        "speedMax": SPEED_MAX,
        "volumeMin": VOLUME_MIN,
        "volumeMax": VOLUME_MAX,
        "reason": reason,
        "reasonText": reason_text,
        "canSpeak": can_speak,
        "path": config_path(root).display().to_string(),
    })
    .to_string()
}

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

/// 局部更新（只改 patch 里出现的键，其余保留）。返回 `{ok, error, status}`。
///
/// **必须保持非阻塞**（P2）：这个函数由 UI 线程直接调用。`status_json` 里有
/// `server_reachable`（一次 TCP 探测，最多等 300 ms × 每个解析出的地址）。
/// 配置一保存、面板一开就探一次，服务没起时就是每次 300 ms 的卡顿。
/// 这里改成「探测结果带缓存、过期就后台刷新」：
///   · 缓存新鲜（[`PROBE_TTL`] 内）⇒ 直接用，零阻塞；
///   · 缓存过期 ⇒ **本次**用旧值、后台线程去探（不阻塞调用方）；
///   · 从没探过 ⇒ 同样先用「未连通」这个保守值，后台立刻探一次。
/// 这样「保存配置」永远是毫秒级的，按钮状态最多晚一个 TTL 才更新。
pub fn set_json(root: &Path, patch: &str) -> String {
    let mut current = load(root);
    let value: serde_json::Value = match serde_json::from_str(patch) {
        Ok(value) => value,
        Err(e) => {
            return serde_json::json!({ "ok": false, "error": format!("语音配置不是合法 JSON：{e}") })
                .to_string()
        }
    };
    if let Some(object) = value.as_object() {
        if let Some(enabled) = object.get("enabled").and_then(|v| v.as_bool()) {
            current.enabled = enabled;
        }
        if let Some(text) = object.get("engine").and_then(|v| v.as_str()) {
            current.engine = text.to_string();
        }
        if let Some(text) = object.get("serverUrl").and_then(|v| v.as_str()) {
            current.server_url = text.to_string();
        }
        if let Some(steps) = object.get("sampleSteps").and_then(|v| v.as_i64()) {
            current.sample_steps = steps as i32;
        }
        if let Some(text) = object.get("textLang").and_then(|v| v.as_str()) {
            current.text_lang = text.to_string();
        }
        if let Some(text) = object.get("referenceAudio").and_then(|v| v.as_str()) {
            current.reference_audio = text.to_string();
        }
        if let Some(text) = object.get("referenceText").and_then(|v| v.as_str()) {
            current.reference_text = text.to_string();
        }
        if let Some(text) = object.get("modelDir").and_then(|v| v.as_str()) {
            current.model_dir = text.to_string();
        }
        if let Some(text) = object.get("device").and_then(|v| v.as_str()) {
            current.device = text.to_string();
        }
        if let Some(on) = object.get("autoStart").and_then(|v| v.as_bool()) {
            current.auto_start = on;
        }
        if let Some(text) = object.get("githubUrl").and_then(|v| v.as_str()) {
            current.github_url = text.to_string();
        }
        if let Some(text) = object.get("hfUrl").and_then(|v| v.as_str()) {
            current.hf_url = text.to_string();
        }
        if let Some(steps) = object.get("numSteps").and_then(|v| v.as_i64()) {
            current.num_steps = steps as i32;
        }
        if let Some(threads) = object.get("numThreads").and_then(|v| v.as_i64()) {
            current.num_threads = threads as i32;
        }
        if let Some(speed) = object.get("speed").and_then(|v| v.as_f64()) {
            current.speed = speed as f32;
        }
        if let Some(volume) = object.get("volume").and_then(|v| v.as_f64()) {
            current.volume = volume as f32;
        }
    }
    // 归一化（夹区间 / 去空白）在落盘前做一次，读回来的状态就是生效值。
    let normalized = parse(&serde_json::to_string(&current).unwrap_or_default());
    if let Err(reason) = save(root, &normalized) {
        return serde_json::json!({ "ok": false, "error": reason }).to_string();
    }
    let status: serde_json::Value =
        serde_json::from_str(&status_json(root)).unwrap_or_else(|_| serde_json::json!({}));
    serde_json::json!({ "ok": true, "error": "", "status": status }).to_string()
}

/// 「选择参考音频」：复用宿主已有的音频文件选择器（单选，取第一条）。
pub fn pick_audio_json() -> String {
    let path = crate::convert::pick_inputs("audio")
        .into_iter()
        .next()
        .unwrap_or_default();
    serde_json::json!({
        "ok": !path.is_empty(),
        "canceled": path.is_empty(),
        "path": path,
    })
    .to_string()
}

/// 朗读一段文本（GPT-SoVITS / gsv.cpp HTTP）。
///
/// **立即返回**：合成 + 播放整段丢到后台线程（单条可能要几百毫秒到几秒）。
/// 参数不完整 / 服务未连通时返回可读错误，供「试听」按钮当场提示。
pub fn speak_json(root: &Path, text: &str) -> String {
    speak_impl(root, text, false)
}

/// 试听专用（Slice S4a）：**绕过 `config.enabled` 总开关**。
///
/// 面板里的「试听」必须在「语音朗读」还关着的时候也能出声 —— 否则用户没法先听效果
/// 再决定要不要打开总开关，而那正是试听按钮的唯一用途。
pub fn speak_preview_json(root: &Path, text: &str) -> String {
    speak_impl(root, text, true)
}

/// 前端打字机用的轻量时长估算（Slice H1b）：按字符数与语速折算，
/// 夹在 `800..=30000` 毫秒 —— 合成还在排队时就能先把唇形节奏告诉你。
fn estimated_duration_ms(text: &str, speed: f32) -> u64 {
    let raw = (text.chars().count() as f32 * 220.0) / speed.max(0.5);
    (raw as u64).clamp(800, 30_000)
}

fn speak_impl(root: &Path, text: &str, force_enabled: bool) -> String {
    let config = load(root);
    let text = text.trim();
    if !config.enabled && !force_enabled {
        return serde_json::json!({ "ok": false, "error": "语音朗读已关闭" }).to_string();
    }
    if text.is_empty() {
        return serde_json::json!({ "ok": false, "error": "没有要朗读的文本" }).to_string();
    }
    // 排队即返回的 `durationMs`：前端拿它立刻对齐打字机语速（真实时长后面只记日志）。
    let duration_ms = estimated_duration_ms(text, config.speed);
    if config.engine == "edge-tts" {
        let spoken = text.to_string();
        let rate = ((config.speed - 1.0) * 6.0).round().clamp(-6.0, 6.0) as i32;
        let volume = (config.volume * 100.0).round().clamp(0.0, 100.0) as i32;
        std::thread::spawn(move || {
            let safe = spoken.replace('\'', "''");
            let script = format!(
                "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; $s.Rate = {rate}; $s.Volume = {volume}; $s.Speak('{safe}'); $s.Dispose()"
            );
            let status = Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            match status {
                Ok(s) if s.success() => crate::pet::tts_done(true, ""),
                Ok(s) => crate::pet::tts_done(false, &format!("Edge/系统语音退出码 {}", s)),
                Err(e) => crate::pet::tts_done(false, &format!("无法调用系统语音：{e}")),
            }
        });
        return serde_json::json!({
            "ok": true,
            "queued": true,
            "engine": "edge-tts",
            "durationMs": duration_ms,
        })
        .to_string();
    }
    if config.engine == ENGINE_ZIPVOICE {
        if config.reference_audio.is_empty() || !Path::new(&config.reference_audio).is_file() {
            return serde_json::json!({ "ok": false, "error": "参考音频未导入或文件不存在" })
                .to_string();
        }
        if config.reference_text.is_empty() {
            return serde_json::json!({ "ok": false, "error": "请填写参考音频对应的文本" })
                .to_string();
        }
        let zv_dir = zipvoice_dir(root, &config);
        let assets = detect_zipvoice_assets(&zv_dir);
        if !assets.is_ready() {
            return serde_json::json!({
                "ok": false,
                "error": format!(
                    "ZipVoice 语音包未就绪：{}（点「一键下载」获取约 130 MB 语音包）",
                    zv_dir.display()
                ),
            })
            .to_string();
        }
        let root = root.to_path_buf();
        let text = text.to_string();
        std::thread::spawn(move || {
            match synthesize_and_play_zipvoice(&root, &assets, &config, &text) {
                Ok(path) => {
                    crate::log::info(format!("[pet-tts] ZipVoice 已播放：{}", path.display()));
                    crate::pet::tts_done(true, "");
                }
                Err(reason) => {
                    crate::log::warn(format!("[pet-tts] ZipVoice 合成/播放失败：{reason}"));
                    crate::pet::tts_done(false, &reason);
                }
            }
        });
        return serde_json::json!({
            "ok": true,
            "queued": true,
            "engine": ENGINE_ZIPVOICE,
            "durationMs": duration_ms,
        })
        .to_string();
    }
    if config.reference_audio.is_empty() || !Path::new(&config.reference_audio).is_file() {
        return serde_json::json!({ "ok": false, "error": "参考音频未导入或文件不存在" })
            .to_string();
    }
    if config.reference_text.is_empty() {
        return serde_json::json!({ "ok": false, "error": "请填写参考音频对应的文本" })
            .to_string();
    }
    if !server_reachable(&config.server_url) {
        return serde_json::json!({
            "ok": false,
            "error": format!("GPT-SoVITS 服务未连通：{}（先启动 Start GAG.bat / gsv_server）", config.server_url),
        })
        .to_string();
    }
    let root = root.to_path_buf();
    let text = text.to_string();
    std::thread::spawn(move || match synthesize_and_play(&root, &config, &text) {
        Ok(path) => {
            crate::log::info(format!("[pet-tts] 已播放：{}", path.display()));
            crate::pet::tts_done(true, "");
        }
        Err(reason) => {
            crate::log::warn(format!("[pet-tts] 合成/播放失败：{reason}"));
            crate::pet::tts_done(false, &reason);
        }
    });
    serde_json::json!({ "ok": true, "queued": true, "durationMs": duration_ms }).to_string()
}

fn synthesize_and_play(
    root: &Path,
    config: &PetVoiceConfig,
    text: &str,
) -> Result<PathBuf, String> {
    let bytes = synthesize_wav(config, text)?;
    let dir = crate::paths::media_cache_dir(root).join("pet-tts");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建朗读临时目录失败：{e}"))?;
    let path = dir.join(format!("pet-{}.wav", crate::cron::now_ms()));
    std::fs::write(&path, bytes).map_err(|e| format!("写朗读音频失败：{e}"))?;
    // 播放结束后**删掉临时 wav**（P2）：旧实现只写不删，`temp/pet-tts` 一天能攒
    // 几百 MB（每次朗读一条）。播放失败也要删 —— 那条文件再也不会被用到。
    let played = play_wav_with_mouth(&path, config.volume);
    let _ = std::fs::remove_file(&path);
    played?;
    Ok(path)
}

/// ZipVoice-Distill (INT8) 合成 + 播放。
///
/// 双通道（Slice S4a）：有 `sherpa-onnx-c-api.dll` 时优先走**进程内 C API**
/// （免起 CLI 进程、参数由 Rust 侧强类型传，不再依赖可执行文件的参数名）；
/// DLL 缺失或 C API 失败才回退到无头 CLI `sherpa-onnx-offline-tts`（`CREATE_NO_WINDOW`）。
fn synthesize_and_play_zipvoice(
    root: &Path,
    assets: &ZipVoiceAssets,
    config: &PetVoiceConfig,
    text: &str,
) -> Result<PathBuf, String> {
    // 蒸馏版 4 步就够：配置里没改过（还是默认 8 步）时优先 4 步，改过就按配置夹到 1..=16。
    let steps = if config.num_steps == STEPS_DEFAULT {
        ZIPVOICE_STEPS_DEFAULT
    } else {
        config.num_steps.clamp(1, 16)
    };
    if assets.c_api_dll.is_some() {
        match synthesize_zipvoice_via_capi(root, assets, config, text, steps) {
            Ok(path) => return Ok(path),
            Err(reason) => crate::log::warn(format!(
                "[pet-tts] ZipVoice C API 合成失败，回退无头 CLI：{reason}"
            )),
        }
    }
    let exe = assets
        .exe
        .as_ref()
        .ok_or_else(|| "缺少 sherpa-onnx-offline-tts 可执行文件".to_string())?;
    // 下面把工作目录切到 exe 所在目录（同目录的 `onnxruntime.dll` /
    // `sherpa-onnx-c-api.dll` 才加载得到），所以 exe 自身必须先变成绝对路径。
    let exe = exe.canonicalize().unwrap_or_else(|_| exe.clone());
    let exe_dir = exe.parent().map(Path::to_path_buf);
    let encoder = assets
        .encoder
        .as_ref()
        .ok_or_else(|| "缺少 ZipVoice encoder 模型".to_string())?;
    let decoder = assets
        .decoder
        .as_ref()
        .ok_or_else(|| "缺少 ZipVoice decoder 模型".to_string())?;
    let vocoder = assets
        .vocoder
        .as_ref()
        .ok_or_else(|| "缺少 ZipVoice vocoder 模型".to_string())?;
    let tokens = assets
        .tokens
        .as_ref()
        .ok_or_else(|| "缺少 tokens.txt".to_string())?;
    let dir = crate::paths::media_cache_dir(root).join("pet-tts");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建朗读临时目录失败：{e}"))?;
    let path = dir.join(format!("pet-{}.wav", crate::cron::now_ms()));
    let mut command = Command::new(&exe);
    // 工作目录 = 运行库目录：`onnxruntime.dll` / `sherpa-onnx-c-api.dll` 在 exe 旁边，
    // 不切过去的话 Windows 直接报 0xC0000135（找不到 DLL）。
    if let Some(dir) = exe_dir.as_ref() {
        command.current_dir(dir);
    }
    command
        .arg("--zipvoice-tokens")
        .arg(tokens)
        .arg("--zipvoice-encoder")
        .arg(encoder)
        .arg("--zipvoice-decoder")
        .arg(decoder)
        .arg("--zipvoice-vocoder")
        .arg(vocoder);
    if let Some(data_dir) = assets.data_dir.as_ref() {
        command.arg("--zipvoice-data-dir").arg(data_dir);
    }
    if let Some(lexicon) = assets.lexicon.as_ref() {
        command.arg("--zipvoice-lexicon").arg(lexicon);
    }
    command
        .arg("--reference-audio")
        .arg(&config.reference_audio)
        .arg("--reference-text")
        .arg(&config.reference_text)
        .arg("--num-steps")
        .arg(steps.to_string())
        .arg("--num-threads")
        .arg(config.num_threads.to_string())
        .arg("--speed")
        .arg(format!("{:.2}", config.speed))
        .arg("--output-filename")
        .arg(&path)
        .arg(text)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let status = command
        .status()
        .map_err(|e| format!("启动 ZipVoice 合成失败：{e}"))?;
    if !status.success() {
        let _ = std::fs::remove_file(&path);
        return Err(format!("ZipVoice 合成失败（退出码 {status}）"));
    }
    if !path.is_file() {
        return Err("ZipVoice 没有产出音频文件".to_string());
    }
    // 与 gsv 同口径：播完（成功或失败）都删临时 wav，不留一地几百 MB 的残片。
    let played = play_wav_with_mouth(&path, config.volume);
    let _ = std::fs::remove_file(&path);
    played?;
    Ok(path)
}

/// 进程内 C API 合成 + 播放（Slice S4a）。
///
/// 参考音频在 Rust 侧解成单声道 `f32` 再喂给 `zipvoice_capi`（sherpa-onnx 的 C API 只
/// 吃采样数组，不认 wav 路径）；产出的 WAV 落到临时目录、播完即删，与 CLI 分支同口径。
fn synthesize_zipvoice_via_capi(
    root: &Path,
    assets: &ZipVoiceAssets,
    config: &PetVoiceConfig,
    text: &str,
    steps: i32,
) -> Result<PathBuf, String> {
    let dll = assets
        .c_api_dll
        .as_ref()
        .ok_or_else(|| "缺少 sherpa-onnx-c-api.dll".to_string())?;
    let encoder = assets
        .encoder
        .as_ref()
        .ok_or_else(|| "缺少 ZipVoice encoder 模型".to_string())?;
    let decoder = assets
        .decoder
        .as_ref()
        .ok_or_else(|| "缺少 ZipVoice decoder 模型".to_string())?;
    let vocoder = assets
        .vocoder
        .as_ref()
        .ok_or_else(|| "缺少 ZipVoice vocoder 模型".to_string())?;
    let tokens = assets
        .tokens
        .as_ref()
        .ok_or_else(|| "缺少 tokens.txt".to_string())?;
    let ref_bytes = std::fs::read(&config.reference_audio)
        .map_err(|e| format!("读取参考音频失败（{}）：{e}", config.reference_audio))?;
    let (ref_samples, ref_sr) = decode_reference_pcm(&ref_bytes)?;
    let wav = crate::zipvoice_capi::synthesize_wav(
        dll,
        encoder,
        decoder,
        vocoder,
        tokens,
        assets.data_dir.as_deref(),
        assets.lexicon.as_deref(),
        &ref_samples,
        ref_sr,
        &config.reference_text,
        text,
        config.speed,
        steps,
        config.num_threads,
    )?;
    let dir = crate::paths::media_cache_dir(root).join("pet-tts");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建朗读临时目录失败：{e}"))?;
    let path = dir.join(format!("pet-{}.wav", crate::cron::now_ms()));
    std::fs::write(&path, wav).map_err(|e| format!("写朗读音频失败：{e}"))?;
    let played = play_wav_with_mouth(&path, config.volume);
    let _ = std::fs::remove_file(&path);
    played?;
    Ok(path)
}

/// 把参考音频（WAV，8bit / 16bit PCM）解成**单声道 `f32`**（-1.0..1.0）+ 采样率。
///
/// 多声道按均值混成单声道：ZipVoice 的参考音频只需要音色，双声道取左声道会丢一半信息。
fn decode_reference_pcm(wav: &[u8]) -> Result<(Vec<f32>, i32), String> {
    let Some(pcm) = PcmInfo::parse(wav) else {
        return Err("参考音频不是可解析的 WAV".to_string());
    };
    if pcm.channels == 0 || pcm.sample_rate == 0 {
        return Err("参考音频缺少声道 / 采样率信息".to_string());
    }
    if pcm.bits != 16 && pcm.bits != 8 {
        return Err(format!("参考音频位深不受支持：{} bit", pcm.bits));
    }
    let channels = pcm.channels as usize;
    let bytes_per_sample = (pcm.bits / 8) as usize;
    let frame_bytes = bytes_per_sample * channels;
    let frames = pcm.data.len() / frame_bytes;
    if frames == 0 {
        return Err("参考音频里没有采样数据".to_string());
    }
    let mut out = Vec::with_capacity(frames);
    for frame in pcm.data.chunks_exact(frame_bytes) {
        let mut sum = 0.0f32;
        for ch in 0..channels {
            let at = ch * bytes_per_sample;
            let sample = if pcm.bits == 16 {
                i16::from_le_bytes([frame[at], frame[at + 1]]) as f32 / 32768.0
            } else {
                (frame[at] as f32 - 128.0) / 128.0
            };
            sum += sample;
        }
        out.push(sum / channels as f32);
    }
    Ok((out, pcm.sample_rate as i32))
}

/// 启动时清一遍朗读临时目录里**上一次会话留下的** `pet-*.wav`。
///
/// 只按文件名前缀匹配（`pet-<毫秒>.wav`），不碰目录里的其它东西；
/// 单条读取失败一律忽略（可能正被别的实例占着）。
fn purge_temp_wavs(root: &Path) -> usize {
    let dir = crate::paths::media_cache_dir(root).join("pet-tts");
    let Ok(read) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("pet-") && name.ends_with(".wav")
            && std::fs::remove_file(entry.path()).is_ok() {
                removed += 1;
            }
    }
    removed
}

fn synthesize_wav(config: &PetVoiceConfig, text: &str) -> Result<Vec<u8>, String> {
    // 这个客户端只打本机 GPT-SoVITS 服务（默认 `http://127.0.0.1:9880`），所以
    // 保留 `.no_proxy()` —— 回环推理不该被系统代理劫持。
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(180))
        .no_proxy()
        .build()
        .map_err(|e| format!("创建 TTS 客户端失败：{e}"))?;
    let url = format!("{}/tts", config.server_url.trim_end_matches('/'));
    let body = serde_json::json!({
        "text": text,
        "text_lang": config.text_lang,
        "ref_audio_path": config.reference_audio,
        "prompt_text": config.reference_text,
        "prompt_lang": config.text_lang,
        "sample_steps": config.sample_steps,
    });
    let response = client
        .post(url)
        .json(&body)
        .send()
        .map_err(|e| format!("请求 GPT-SoVITS 失败：{e}"))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .map_err(|e| format!("读取 GPT-SoVITS 响应失败：{e}"))?;
    if !status.is_success() {
        let snippet = String::from_utf8_lossy(&bytes[..bytes.len().min(300)]);
        return Err(format!("GPT-SoVITS 返回 {}：{}", status.as_u16(), snippet));
    }
    if !bytes.starts_with(b"RIFF") || bytes.len() < 44 {
        return Err("GPT-SoVITS 返回的不是 WAV（检查 gsv_server 是否正常）".to_string());
    }
    Ok(bytes.to_vec())
}

/// 口型同步的窗口长度（毫秒）：**~30ms 一格**，与引擎侧 `setMouthOpen` 的改写节拍对上。
pub const MOUTH_STEP_MS: u64 = 30;

/// 一段 WAV 里 PCM 声道的「响度包络」（CMD-035 口型同步）。
///
/// 返回**归一化到 0..1** 的 RMS 序列，每格 [`MOUTH_STEP_MS`]；解析不了（非 PCM / 损坏 /
/// 空数据）⇒ 空 Vec（调用方据此静默跳过，不影响出声）。
///
/// 单声道 / 双声道都吃，8bit 与 16bit PCM 都吃（GPT-SoVITS 的默认输出是 16bit 单声道，
/// 但 gsv.cpp 换过几次头部，宁可多认两种也不要在用户那儿静默没口型）。
pub fn mouth_envelope(wav: &[u8]) -> Vec<f32> {
    let Some(pcm) = PcmInfo::parse(wav) else {
        return Vec::new();
    };
    if pcm.data.is_empty() || pcm.sample_rate == 0 || pcm.channels == 0 {
        return Vec::new();
    }
    let frame_bytes = (pcm.bits / 8) as usize * pcm.channels as usize;
    if frame_bytes == 0 {
        return Vec::new();
    }
    let frames_per_step = (pcm.sample_rate as u64 * MOUTH_STEP_MS / 1000).max(1) as usize;
    let frame_count = pcm.data.len() / frame_bytes;
    if frame_count == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(frame_count / frames_per_step + 1);
    let mut peak: f32 = 0.0;
    for chunk in pcm.data.chunks(frames_per_step * frame_bytes) {
        out.push(rms_of(chunk, pcm.bits, &mut peak));
    }
    // 归一化到这一段音频自己的峰值：TTS 的音量因人而异，用绝对刻度会让不同参考音频
    // 一个满口型、一个几乎不动。峰值 0（纯静音）⇒ 全 0。
    if peak > 0.0 {
        for value in out.iter_mut() {
            *value = (*value / peak).clamp(0.0, 1.0);
        }
    }
    out
}

/// 一小段 PCM 的 RMS（线性幅度，未归一化）。`peak` 顺带记录本段的最大绝对值。
fn rms_of(data: &[u8], bits: u16, peak: &mut f32) -> f32 {
    let mut sum = 0.0f64;
    let mut count = 0u32;
    match bits {
        16 => {
            for pair in data.chunks_exact(2) {
                let sample = i16::from_le_bytes([pair[0], pair[1]]) as f64 / 32768.0;
                sum += sample * sample;
                let abs = sample.abs() as f32;
                if abs > *peak {
                    *peak = abs;
                }
                count += 1;
            }
        }
        8 => {
            for byte in data {
                let sample = (*byte as f64 - 128.0) / 128.0;
                sum += sample * sample;
                let abs = sample.abs() as f32;
                if abs > *peak {
                    *peak = abs;
                }
                count += 1;
            }
        }
        _ => {}
    }
    if count == 0 {
        return 0.0;
    }
    (sum / count as f64).sqrt() as f32
}

/// WAV 里定位 PCM 数据块所需的最小信息。
struct PcmInfo<'a> {
    channels: u16,
    sample_rate: u32,
    bits: u16,
    data: &'a [u8],
}

impl<'a> PcmInfo<'a> {
    fn parse(wav: &'a [u8]) -> Option<Self> {
        if wav.len() < 44 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
            return None;
        }
        let mut channels = 0u16;
        let mut sample_rate = 0u32;
        let mut bits = 0u16;
        let mut data: Option<&[u8]> = None;
        let mut at = 12usize;
        while at + 8 <= wav.len() {
            let id = &wav[at..at + 4];
            let len = u32::from_le_bytes([wav[at + 4], wav[at + 5], wav[at + 6], wav[at + 7]])
                as usize;
            let body_at = at + 8;
            let body_end = body_at.saturating_add(len).min(wav.len());
            if id == b"fmt " && len >= 16 && body_at + 16 <= wav.len() {
                channels = u16::from_le_bytes([wav[body_at + 2], wav[body_at + 3]]);
                sample_rate = u32::from_le_bytes([
                    wav[body_at + 4],
                    wav[body_at + 5],
                    wav[body_at + 6],
                    wav[body_at + 7],
                ]);
                bits = u16::from_le_bytes([wav[body_at + 14], wav[body_at + 15]]);
            } else if id == b"data" {
                data = Some(&wav[body_at..body_end]);
                break;
            }
            // 块长度是奇数时有一字节填充（RIFF 规范）；块头本身也随之前进 8 字节。
            at = body_at.saturating_add(len).saturating_add(len & 1);
        }
        Some(PcmInfo {
            channels,
            sample_rate,
            bits,
            data: data?,
        })
    }
}

/// 一段 WAV 的播放时长（毫秒，Slice H1b）。
///
/// 只看 `data` 块的字节数与 `fmt ` 里的声道 / 位深 / 采样率，不解码；
/// 头不合法或采样率为 0 时返回 0（宁可不报时长，也不能 panic）。
pub fn wav_duration_ms(wav: &[u8]) -> u64 {
    let Some(info) = PcmInfo::parse(wav) else {
        return 0;
    };
    let frame_bytes = info.channels as u64 * (info.bits / 8) as u64;
    if frame_bytes == 0 || info.sample_rate == 0 {
        return 0;
    }
    (info.data.len() as u64) / frame_bytes * 1000 / info.sample_rate as u64
}

/// 边播边推口型（CMD-035）：把 [`mouth_envelope`] 的每一格发给桌宠窗的模型。
///
/// 与播放**并行**跑（独立线程 + 截止时间），播完或超时都会补一条 `null` 把嘴合上；
/// 窗口没开 / 引擎不支持 ⇒ 全程静默失败。**不做逐样本回调**：rodio 的 sink 在
/// `sleep_until_end()` 期间拿不到播放位置，按墙钟推进与 `MOUTH_STEP_MS` 同精度。
fn drive_mouth(envelope: &[f32], volume: f32) {
    if envelope.is_empty() {
        return;
    }
    let value = volume.clamp(VOLUME_MIN, VOLUME_MAX);
    let step = Duration::from_millis(MOUTH_STEP_MS);
    let started = std::time::Instant::now();
    for (index, level) in envelope.iter().enumerate() {
        // 按墙钟对齐：合成 / 播放启动抖动不会让包络越跑越偏。
        let due = step * (index as u32 + 1);
        let now = started.elapsed();
        if due > now {
            std::thread::sleep(due - now);
        }
        let _ = crate::pet::set_mouth_open(*level * value);
    }
    // 尾部必合：否则最后一口型会一直挂在模型上。
    let _ = crate::pet::set_mouth_open(-1.0);
}

/// 用 rodio 播一段 WAV（一次性 sink，播完即弃；与音乐播放互不干扰）。
fn play_wav(path: &Path, volume: f32) -> Result<(), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("打开音频失败：{e}"))?;
    let decoder = rodio::Decoder::try_from(file).map_err(|e| format!("解码音频失败：{e}"))?;
    let mut device = rodio::DeviceSinkBuilder::open_default_sink()
        .map_err(|_| "没有可用的音频输出设备".to_string())?;
    device.log_on_drop(false);
    let player = rodio::Player::connect_new(device.mixer());
    player.set_volume(volume.clamp(VOLUME_MIN, VOLUME_MAX));
    player.append(decoder);
    player.sleep_until_end();
    Ok(())
}

/// 播一段 WAV 并顺带驱动口型（CMD-035）。
///
/// 包络先从**文件字节**算出来（解码前，因为 `rodio::Decoder` 会吃掉 `File`），
/// 播放与口型互不阻塞：口型线程出错只丢口型，出声照旧。
fn play_wav_with_mouth(path: &Path, volume: f32) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("读取音频失败：{e}"))?;
    // Slice H1b：真实 WAV 字节到手后再把实测时长记一笔日志（与排队时的估算对照）。
    let real_ms = wav_duration_ms(&bytes);
    if real_ms > 0 {
        crate::log::info(format!("[pet-tts] 实际音频时长 {real_ms} ms"));
    }
    let envelope = mouth_envelope(&bytes);
    let mouth = if envelope.is_empty() {
        None
    } else {
        let thread = std::thread::Builder::new()
            .name("lunac-pet-mouth".to_string())
            .spawn(move || drive_mouth(&envelope, volume));
        thread.ok()
    };
    let played = play_wav(path, volume);
    // 播放已结束：口型线程按墙钟自然收尾；这里只兜底一次「合嘴」。
    let _ = crate::pet::set_mouth_open(-1.0);
    if let Some(thread) = mouth {
        // 播完后最多再等 1 格，绝不因为口型线程拖住删除临时文件。
        let _ = thread.join();
    }
    played
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-pet-voice-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn defaults_match_v1_and_clamp_out_of_range_values() {
        let config = PetVoiceConfig::default();
        assert!(config.enabled);
        assert_eq!(config.engine, ENGINE_GSV);
        assert_eq!(config.server_url, "http://127.0.0.1:9880");
        assert_eq!(config.sample_steps, 4);
        assert_eq!(config.text_lang, "all_zh");
        assert_eq!(config.speed, 1.0);
        assert_eq!(config.volume, 1.0);
        assert_eq!(config.num_steps, 8);
        assert_eq!(config.num_threads, 4);

        let parsed = parse(
            r#"{"enabled":false,"speed":9.5,"volume":-3,"numSteps":999,"numThreads":0,
                "referenceAudio":"  D:/a.wav  ","referenceText":"  你好  "}"#,
        );
        assert!(!parsed.enabled);
        assert_eq!(parsed.speed, SPEED_MAX);
        assert_eq!(parsed.volume, VOLUME_MIN);
        assert_eq!(parsed.num_steps, 32);
        // 0 / 负数 ⇒ 回落默认（v1 clampInt 口径）。
        assert_eq!(parsed.num_threads, THREADS_DEFAULT);
        assert_eq!(parsed.reference_audio, "D:/a.wav");
        assert_eq!(parsed.reference_text, "你好");
    }

    /// Batch 30：盘上遗留的旧仓库地址在 `normalize` 里迁移到新默认下载页，
    /// 用户自己填的地址原样保留。
    #[test]
    fn legacy_github_url_is_migrated_and_custom_url_preserved() {
        let legacy = parse(r#"{"githubUrl":"https://github.com/LythrumMoon/lunac-plugins/releases"}"#);
        assert_eq!(legacy.github_url, default_github_url());
        // 末尾多一个斜杠 / 大小写差异的旧值同样迁移。
        let legacy_slash = parse(r#"{"githubUrl":"https://GitHub.com/LythrumMoon/lunac-plugins/releases/"}"#);
        assert_eq!(legacy_slash.github_url, default_github_url());

        let custom = parse(r#"{"githubUrl":"https://example.com/my/releases"}"#);
        assert_eq!(custom.github_url, "https://example.com/my/releases");
    }

    /// 拼一段最小可解 WAV：16bit 单声道，`samples` 按给定幅度填充。
    fn wav16(sample_rate: u32, samples: &[i16]) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes()); // fmt 块长度
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // 单声道
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
        out.extend_from_slice(&2u16.to_le_bytes()); // block align
        out.extend_from_slice(&16u16.to_le_bytes()); // bits
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for sample in samples {
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    /// 口型包络：每格 ~30ms、归一化到自身峰值、静音段为 0、坏数据返回空。
    #[test]
    fn mouth_envelope_is_per_step_rms_normalized_to_peak() {
        // 16kHz ⇒ 每格 480 个样本。
        let frames_per_step = 16_000 * MOUTH_STEP_MS as usize / 1000;
        assert_eq!(frames_per_step, 480);

        // 第 1 格满幅、第 2 格静音、第 3 格半幅。
        let mut samples = Vec::new();
        samples.extend(std::iter::repeat_n(32767i16, frames_per_step));
        samples.extend(std::iter::repeat_n(0i16, frames_per_step));
        samples.extend(std::iter::repeat_n(16384i16, frames_per_step));
        let envelope = mouth_envelope(&wav16(16_000, &samples));

        assert_eq!(envelope.len(), 3);
        assert!((envelope[0] - 1.0).abs() < 0.01, "满幅格应归一到 1: {envelope:?}");
        assert_eq!(envelope[1], 0.0, "静音格必须是 0");
        assert!(
            (envelope[2] - 0.5).abs() < 0.02,
            "半幅格应约为峰值的一半: {envelope:?}"
        );

        // 坏数据 / 空数据：一律空 Vec（调用方据此跳过口型，不出声照旧）。
        assert!(mouth_envelope(b"").is_empty());
        assert!(mouth_envelope(b"RIFFxxxxWAVE").is_empty());
        assert!(mouth_envelope(&wav16(16_000, &[])).is_empty());
    }

    /// 全静音：峰值 0 ⇒ 全 0（不做除零）。
    #[test]
    fn mouth_envelope_of_silence_is_all_zero() {
        let envelope = mouth_envelope(&wav16(8_000, &vec![0i16; 800]));
        assert!(!envelope.is_empty());
        assert!(envelope.iter().all(|v| *v == 0.0));
    }

    /// Slice X1：探测顺序必须优先命中无头 `runtime/gsv/gsv_server.exe`，
    /// 而不是会弹第三方蓝白 GUI 的 `Start GAG.bat`；旧包（只有 bat）仍兜底命中。
    #[test]
    fn launcher_prefers_headless_gsv_server_over_gui_bat() {
        let root = temp_root("launcher-order");
        std::fs::write(root.join("Start GAG.bat"), "@echo off\n").unwrap();
        std::fs::create_dir_all(root.join("runtime").join("gsv")).unwrap();
        let server = root.join("runtime").join("gsv").join("gsv_server.exe");
        std::fs::write(&server, b"MZ").unwrap();
        assert_eq!(find_launcher(&root, 4), Some(server));

        // 根目录下的裸可执行文件同样优先于任何 bat。
        let bare = temp_root("launcher-bare");
        std::fs::write(bare.join("Start GAG.bat"), "@echo off\n").unwrap();
        let direct = bare.join("gsv_server.exe");
        std::fs::write(&direct, b"MZ").unwrap();
        assert_eq!(find_launcher(&bare, 4), Some(direct));

        // 老整合包（目录里一个 exe 都没有）：bat 兜底不能丢。
        let legacy = temp_root("launcher-legacy");
        std::fs::write(legacy.join("Start GAG.bat"), "@echo off\n").unwrap();
        assert_eq!(
            find_launcher(&legacy, 4),
            Some(legacy.join("Start GAG.bat"))
        );
    }

    #[test]
    fn broken_json_falls_back_to_defaults() {        let parsed = parse("{not json");
        assert!(parsed.enabled);
        assert_eq!(parsed.speed, 1.0);
    }

    #[test]
    fn save_and_load_round_trip() {
        let root = temp_root("round-trip");
        let config = PetVoiceConfig {
            enabled: false,
            speed: 1.4,
            volume: 0.35,
            reference_text: "这是参考音色".to_string(),
            ..Default::default()
        };
        save(&root, &config).unwrap();
        let loaded = load(&root);
        assert!(!loaded.enabled);
        assert_eq!(loaded.speed, 1.4);
        assert_eq!(loaded.volume, 0.35);
        assert_eq!(loaded.reference_text, "这是参考音色");
        assert!(
            config_path(&root).ends_with("config\\pet\\pet-voice.json")
                || config_path(&root).ends_with("config/pet/pet-voice.json")
        );
    }

    #[test]
    fn gpt_sovits_status_checks_server_and_reference() {
        use std::net::TcpListener;
        let root = temp_root("gsv-status");
        // 默认引擎 = GPT-SoVITS；服务没起 ⇒ gsv_server_unreachable。
        let status: serde_json::Value = serde_json::from_str(&status_json(&root)).unwrap();
        assert_eq!(status["engine"], ENGINE_GSV);
        assert_eq!(status["reason"], "model_missing");
        assert_eq!(status["canSpeak"], false);

        let model = model_dir(&root, &load(&root));
        std::fs::create_dir_all(model.join("models")).unwrap();
        std::fs::write(model.join("Start.bat"), "@echo off\n").unwrap();
        std::fs::write(model.join("models").join("a.gguf"), b"gguf").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let audio = root.join("ref.wav");
        std::fs::write(&audio, b"RIFF").unwrap();
        let audio_json = audio.display().to_string().replace('\\', "\\\\");
        let patch = format!(
            r#"{{"serverUrl":"http://127.0.0.1:{port}","referenceAudio":"{audio_json}","referenceText":"参考文本"}}"#
        );
        let reply: serde_json::Value = serde_json::from_str(&set_json(&root, &patch)).unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["status"]["modelFiles"], 1);
        // 探测现在走「缓存 + 后台刷新」（P2：不让 UI 线程等 300ms TCP）。刚保存完
        // 配置时缓存里还没有这个新 url，所以第一次读出来是「未连通」这个保守值 ——
        // 这正是非阻塞的代价。等后台线程探完再读一次，必须是 ready。
        // （`status_json` 自己也会触发刷新，所以两处都可以读。）
        let mut ready = reply["status"]["serverReady"].as_bool().unwrap_or(false);
        for _ in 0..200 {
            if ready {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
            let status: serde_json::Value = serde_json::from_str(&status_json(&root)).unwrap();
            ready = status["serverReady"].as_bool().unwrap_or(false);
        }
        assert!(
            ready,
            "后台探测必须把「服务已起」这个结论刷进缓存（最多等 4 秒）"
        );
        let status: serde_json::Value = serde_json::from_str(&status_json(&root)).unwrap();
        assert_eq!(status["reason"], "ready");
        assert_eq!(status["canSpeak"], true);
        drop(listener);
    }

    #[test]
    fn gsv_request_uses_expected_payload_and_accepts_wav() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::mpsc;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel::<String>();
        let handle = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let n = socket.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let _ = tx.send(request);
            let mut wav = b"RIFF".to_vec();
            wav.extend_from_slice(&[0u8; 40]);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                wav.len()
            );
            let _ = socket.write_all(head.as_bytes());
            let _ = socket.write_all(&wav);
        });

        let config = PetVoiceConfig {
            server_url: format!("http://127.0.0.1:{port}"),
            reference_audio: "D:/ref.wav".to_string(),
            reference_text: "参考文本".to_string(),
            ..Default::default()
        };
        let bytes = synthesize_wav(&config, "你好").unwrap();
        assert!(bytes.starts_with(b"RIFF"));
        let request = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(request.contains("/tts"), "{request}");
        assert!(request.contains("\"text\":\"你好\""), "{request}");
        assert!(request.contains("\"sample_steps\":4"), "{request}");
        assert!(request.contains("\"ref_audio_path\":\"D:/ref.wav\""), "{request}");
        assert!(request.contains("\"prompt_text\":\"参考文本\""), "{request}");
        handle.join().unwrap();
    }

    /// Slice Z1：ZipVoice-Distill (INT8) 引擎往返 + 资产体检。
    ///
    /// 无头 CLI 按需合成 ⇒ `serverReady` 跟 `assetsReady` 走，没有常驻服务那一步。
    #[test]
    fn zipvoice_engine_round_trips_and_detects_assets() {
        let root = temp_root("zipvoice-engine");
        // ① 引擎名往返：写入 `zipvoice` 后状态与落盘值都还是 `zipvoice`。
        let reply: serde_json::Value =
            serde_json::from_str(&set_json(&root, r#"{"engine":"zipvoice"}"#)).unwrap();
        assert_eq!(reply["ok"], true, "{}", reply["error"]);
        assert_eq!(reply["status"]["engine"], ENGINE_ZIPVOICE);
        assert_eq!(load(&root).engine, ENGINE_ZIPVOICE, "落盘值不被归一到 gsv");
        // 旧面板的 `gpt-sovits` 与 `gpt_sovits` 仍然归一到 GPT-SoVITS。
        assert_eq!(parse(r#"{"engine":"gpt-sovits"}"#).engine, ENGINE_GSV);

        // ② 没有任何资产 ⇒ model_missing，不能说话。
        let status: serde_json::Value = serde_json::from_str(&status_json(&root)).unwrap();
        assert_eq!(status["reason"], "model_missing");
        assert_eq!(status["assetsReady"], false);
        assert_eq!(status["canSpeak"], false);

        // ③ 补齐五个资产 + 参考音频/文本 ⇒ 全绿（serverReady 直接跟 assetsReady 走）。
        let zv = zipvoice_dir(&root, &load(&root));
        std::fs::create_dir_all(&zv).unwrap();
        for name in [
            "sherpa-onnx-offline-tts.exe",
            "text_encoder_int8.onnx",
            "fm_decoder_int8.onnx",
            "vocos_24khz.onnx",
            "tokens.txt",
        ] {
            std::fs::write(zv.join(name), b"stub").unwrap();
        }
        let assets = detect_zipvoice_assets(&zv);
        assert!(assets.is_ready(), "五个资产应全部识别：{assets:?}");
        assert!(
            assets.encoder.as_ref().is_some_and(|p| p.ends_with("text_encoder_int8.onnx")),
            "encoder 优先 int8：{:?}",
            assets.encoder
        );
        assert!(
            assets.decoder.as_ref().is_some_and(|p| p.ends_with("fm_decoder_int8.onnx")),
            "decoder 优先 int8：{:?}",
            assets.decoder
        );

        let ref_wav = root.join("ref.wav");
        std::fs::write(&ref_wav, b"RIFF").unwrap();
        let patch = serde_json::json!({
            "engine": "zipvoice",
            "referenceAudio": ref_wav.display().to_string(),
            "referenceText": "你好呀",
        })
        .to_string();
        let reply: serde_json::Value = serde_json::from_str(&set_json(&root, &patch)).unwrap();
        assert_eq!(reply["ok"], true, "{}", reply["error"]);
        let status = &reply["status"];
        assert_eq!(status["engine"], ENGINE_ZIPVOICE);
        assert_eq!(status["assetsReady"], true);
        assert_eq!(status["serverReady"], true);
        assert_eq!(status["reason"], "ready");
        assert_eq!(status["canSpeak"], true);
        assert_eq!(
            status["modelDir"],
            zv.display().to_string(),
            "资产目录应指向 zipvoice_dir"
        );
    }
}
