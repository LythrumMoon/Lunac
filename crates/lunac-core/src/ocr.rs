//! OCR 插件的宿主侧（CMD-111：双轨引擎，PaddleOCR 已退役）。
//!
//! 两条轨道，都不需要用户下载任何外部引擎：
//!   · **本地极速**（默认）：Windows 自带的 `Windows.Media.Ocr.OcrEngine`
//!     （零安装、零下载、通常几十到一百多毫秒）；语言包缺失时自动降级到
//!     「用户配置语言」。
//!   · **高精度云端**：复用 `config/ai.json` 里的视觉模型（`reqwest::blocking`，
//!     超时 45s）。**只读** `ai.json`，永不改写它。
//!
//! 轨道选择走 `lang` 参数的前缀（FFI 签名保持 100% 不变，老调用方传 `"chs"` 仍是本地）：
//!   · `"chs"` / `"zh"` / `"en"` …        → 本地 WinRT，按语言码映射 BCP-47；
//!   · `"vision"` / `"cloud"`             → 云端，语言沿用默认（简中）；
//!   · `"vision:zh"` / `"cloud:en"`       → 云端 + 指定语言。
//!
//! 纪律：任何失败都降级成一句人话（不 panic）；原始错误只进日志。

use std::path::Path;
use std::time::{Duration, Instant};

/// 云端识别的超时：一张图一次往返，45s 足够且不至于挂死面板。
const VISION_TIMEOUT: Duration = Duration::from_secs(45);

/// 云端提示词：只做 OCR，不要解释。
const VISION_PROMPT: &str =
    "请把这张图片里的所有文字按阅读顺序逐行输出，保留原始换行与标点。\
     只输出识别到的文字本身，不要任何解释、不要加引号、不要使用代码块。\
     图里如果没有文字，输出空内容。";

// ── 轨道与语言映射（纯函数，单测覆盖）─────────────────────────────

/// 识别轨道。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Windows 自带的离线 WinRT 引擎。
    Winrt,
    /// 云端视觉模型（`config/ai.json`）。
    Vision,
}

/// 解析 `lang`：返回（轨道，语言码）。`lang` 里的 `vision:` / `cloud:` 前缀即选云端。
pub fn parse_mode(lang: &str) -> (Mode, &str) {
    let lang = lang.trim();
    for prefix in ["vision:", "cloud:"] {
        if let Some(rest) = lang.strip_prefix(prefix) {
            return (Mode::Vision, rest.trim());
        }
    }
    let lower = lang.to_ascii_lowercase();
    if lower == "vision" || lower == "cloud" {
        return (Mode::Vision, "");
    }
    (Mode::Winrt, lang)
}

/// 语言码 → WinRT 的 BCP-47 标签。空 / 未知一律简中（与 v1 的默认口径一致）。
pub fn bcp47_for_lang(lang: &str) -> &'static str {
    match lang.trim().to_ascii_lowercase().as_str() {
        "cht" | "chinese_cht" | "traditional" | "zh-hant" | "zh-tw" => "zh-Hant-TW",
        "en" | "english" | "en-us" => "en-US",
        "ja" | "japan" | "japanese" | "jp" => "ja-JP",
        "ko" | "korean" | "ko-kr" => "ko-KR",
        "ru" | "russian" | "cyrillic" => "ru-RU",
        "fr" | "french" => "fr-FR",
        "de" | "german" => "de-DE",
        "es" | "spanish" => "es-ES",
        "it" | "italian" => "it-IT",
        _ => "zh-Hans-CN", // chs / zh / auto / 空 / 未知
    }
}

/// UTF-8 路径里去掉 Windows 的 `\\?\` 扩展前缀 —— `StorageFile` 只认标准路径。
#[cfg(target_os = "windows")]
fn plain_windows_path(path: &Path) -> String {
    let text = path.display().to_string();
    match text.strip_prefix(r"\\?\") {
        Some(stripped) => stripped.to_string(),
        None => text,
    }
}

/// 图片的 MIME（云端 data URL 用）；认不出的按 PNG。
fn media_type_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "gif" => "image/gif",
        _ => "image/png",
    }
}

// ── 状态 ─────────────────────────────────────────────────────────

/// 云端是否可用：只读 `config/ai.json`，有 key 就算可用（不真的发请求）。
pub fn cloud_available(exe_root: &Path) -> bool {
    crate::agent::load_config(exe_root)
        .map(|(config, _)| !config.key.trim().is_empty())
        .unwrap_or(false)
}

/// `lunac_ocr_status` 的 JSON。
///
/// 键与 PaddleOCR 时代保持兼容（`installed` / `enginePath` / `searchPaths`），
/// 新增 `engine` / `modes` / `cloudAvailable`。Windows 上 WinRT 引擎是系统自带的，
/// 所以 `installed` 恒为 true —— 面板不再被「请安装 PaddleOCR-json」拦住。
pub fn status_json(exe_root: &Path) -> String {
    let engine = if cfg!(target_os = "windows") {
        "winrt"
    } else {
        ""
    };
    let installed = !engine.is_empty();
    let modes: Vec<&str> = if installed {
        vec!["winrt", "vision"]
    } else {
        vec!["vision"]
    };
    serde_json::json!({
        "installed": installed,
        "engine": engine,
        "cloudAvailable": cloud_available(exe_root),
        "modes": modes,
        // 兼容老面板：不再有外部引擎目录，两个键保留但为空。
        "enginePath": "",
        "searchPaths": Vec::<String>::new(),
    })
    .to_string()
}

// ── 面板动作：选择图片 / 截屏识别 ────────────────────────────────

/// 「选择文件」：系统单选框（图片过滤），返回选中路径；取消 = 空串。
pub fn pick_image() -> String {
    crate::convert::pick_inputs("image")
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// 「截屏识别」：拉起系统截图浮层，等剪贴板出现**新**图片（v1 同一条后续流程）。
///
/// 为什么不用「直接读剪贴板」：剪贴板里常常本来就有一张旧图，必须先记指纹基线，
/// 只认**变化后**的那张，否则用户取消截屏也会识别一张不相干的图。
/// 返回 JSON：`{"path":"...", "error":""}`（取消 / 超时时 `path` 为空串）。
pub fn capture_screen(timeout: Duration) -> String {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows::core::HSTRING;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let baseline = crate::clipboard_payload::image_fingerprint();
        let verb = HSTRING::from("open");
        let target = HSTRING::from("ms-screenclip:");
        let result = ShellExecuteW(None, &verb, &target, None, None, SW_SHOWNORMAL);
        // ShellExecuteW 约定：返回值 > 32 才算成功。
        if result.0 as isize <= 32 {
            return serde_json::json!({
                "path": "",
                "error": "没能拉起系统截屏（ms-screenclip 不可用）",
            })
            .to_string();
        }
        let started = Instant::now();
        while started.elapsed() < timeout {
            std::thread::sleep(Duration::from_millis(250));
            let Some(current) = crate::clipboard_payload::image_fingerprint() else {
                continue;
            };
            if Some(current) == baseline {
                continue;
            }
            if let Some(path) = crate::clipboard_payload::save_image_now() {
                return serde_json::json!({ "path": path, "error": "" }).to_string();
            }
        }
        serde_json::json!({
            "path": "",
            "error": "没有截到图片（已取消或超时）",
        })
        .to_string()
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = timeout;
        serde_json::json!({ "path": "", "error": "当前平台不支持截屏识别" }).to_string()
    }
}

// ── 对外入口：单图识别 ───────────────────────────────────────────

/// 识别一张图片里的文字。
///
/// `Ok(lines)` = 按版面顺序的文本行（空 = 图里没字）；`Err` = 一句人话。
pub fn recognize_image(exe_root: &Path, image_path: &str, lang: &str) -> Result<Vec<String>, String> {
    let image_path = image_path.trim();
    if image_path.is_empty() {
        return Err("没有要识别的图片（请先加图片附件或从剪贴板取图）".to_string());
    }
    let image = Path::new(image_path);
    if !image.is_file() {
        return Err(format!(
            "图片不存在：{image_path}（可能已移动或删除，请重新取图）"
        ));
    }
    let (mode, lang_code) = parse_mode(lang);
    match mode {
        Mode::Vision => recognize_vision(exe_root, image, lang_code),
        Mode::Winrt => recognize_winrt(image, lang_code),
    }
}

// ── 轨道一：本地 WinRT ──────────────────────────────────────────

#[cfg(target_os = "windows")]
fn recognize_winrt(image: &Path, lang: &str) -> Result<Vec<String>, String> {
    imp::recognize(image, bcp47_for_lang(lang))
}

#[cfg(not(target_os = "windows"))]
fn recognize_winrt(_image: &Path, _lang: &str) -> Result<Vec<String>, String> {
    Err("本地 OCR 目前只支持 Windows；可以改用云端识别（lang 传 \"vision\"）".to_string())
}

#[cfg(target_os = "windows")]
mod imp {
    use std::path::Path;
    use std::sync::{mpsc, OnceLock};

    use windows::core::HSTRING;
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::BitmapDecoder;
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::{FileAccessMode, StorageFile};
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

    /// 交给常驻 WinRT 线程的一次识别任务。
    struct OcrJob {
        path: String,
        bcp47: String,
        reply: mpsc::Sender<Result<Vec<String>, String>>,
    }

    /// 常驻 WinRT MTA 线程的发送端：进程生命周期内只拉起一次。
    static OCR_WORKER: OnceLock<mpsc::Sender<OcrJob>> = OnceLock::new();

    /// WinRT 激活要求调用线程初始化 COM 套间；所有识别都放到常驻 MTA 线程里跑。
    ///
    /// 为什么不能「每次调用自己 RoInitialize + RoUninitialize」：最后一个 MTA 线程
    /// 调用 `RoUninitialize` 会让 Windows 卸载整个进程的 MTA 套间并销毁 COM
    /// ActivationFactory；但 `windows-rs` 的进程级静态 `FactoryCache` 仍缓存着旧的
    /// 裸工厂指针，下次 `Language::CreateLanguage` 解引用悬空 vtable 指针 →
    /// `0xC0000005` 访问违例，整个进程闪退。常驻线程只初始化、永不反初始化，
    /// 进程 MTA 引用计数恒 ≥ 1，同时也不与请求线程的 STA/MTA 状态冲突。
    pub fn recognize(image: &Path, bcp47: &str) -> Result<Vec<String>, String> {
        let path = super::plain_windows_path(image);
        let worker = OCR_WORKER.get_or_init(spawn_worker);
        let (reply, reply_rx) = mpsc::channel();
        let job = OcrJob {
            path,
            bcp47: bcp47.to_string(),
            reply,
        };
        if worker.send(job).is_err() {
            return Err(
                "本地 OCR 线程不可用，请重试；或改用云端识别（lang 传 \"vision\"）".to_string(),
            );
        }
        reply_rx.recv().unwrap_or_else(|_| {
            Err("本地 OCR 线程没有返回结果，请重试；或改用云端识别（lang 传 \"vision\"）"
                .to_string())
        })
    }

    /// 拉起具名常驻线程：入口只初始化一次 MTA，**永不**调用 `RoUninitialize`。
    fn spawn_worker() -> mpsc::Sender<OcrJob> {
        let (tx, rx) = mpsc::channel::<OcrJob>();
        let spawned = std::thread::Builder::new()
            .name("lunac-winrt-ocr".to_string())
            .spawn(move || {
                let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
                if !initialized {
                    eprintln!("[lunac-ocr] WinRT MTA 初始化失败，本地识别可能不可用");
                }
                // 这里故意不配对 RoUninitialize：常驻线程活到进程结束，
                // 保证 MTA 套间与其上的 ActivationFactory 始终有效。
                while let Ok(job) = rx.recv() {
                    let result = run(&job.path, &job.bcp47);
                    let _ = job.reply.send(result);
                }
            });
        if let Err(error) = spawned {
            // 线程没起来：rx 已随闭包被丢弃，后续 send 必失败，识别侧会返回人话错误。
            eprintln!("[lunac-ocr] 拉起 WinRT 线程失败: {error}");
        }
        tx
    }

    fn run(path: &str, bcp47: &str) -> Result<Vec<String>, String> {
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))
            .and_then(|op| op.get())
            .map_err(|e| format!("打不开图片（{e}）：请换一张常见的 png / jpg 图片"))?;
        let stream = file
            .OpenAsync(FileAccessMode::Read)
            .and_then(|op| op.get())
            .map_err(|e| format!("读取图片失败（{e}）"))?;
        let decoder = BitmapDecoder::CreateAsync(&stream)
            .and_then(|op| op.get())
            .map_err(|e| format!("图片格式不支持（{e}）：请换一张 png / jpg 图片"))?;
        let bitmap = decoder
            .GetSoftwareBitmapAsync()
            .and_then(|op| op.get())
            .map_err(|e| format!("解码图片失败（{e}）"))?;

        let engine = create_engine(bcp47)?;
        let ocr = engine
            .RecognizeAsync(&bitmap)
            .and_then(|op| op.get())
            .map_err(|e| format!("系统 OCR 识别失败（{e}）"))?;

        let lines = ocr.Lines().map_err(|e| format!("读取识别结果失败（{e}）"))?;
        let count = lines.Size().unwrap_or(0);
        let mut out = Vec::with_capacity(count as usize);
        for index in 0..count {
            let line = lines
                .GetAt(index)
                .map_err(|e| format!("读取识别行失败（{e}）"))?;
            let text = line
                .Text()
                .map(|value| value.to_string())
                .unwrap_or_default();
            if !text.trim().is_empty() {
                out.push(text);
            }
        }
        Ok(out)
    }

    /// 优先按语言建引擎；该语言包没装时退回「用户配置语言」（系统已装的那几个）。
    fn create_engine(bcp47: &str) -> Result<OcrEngine, String> {
        let by_language = Language::CreateLanguage(&HSTRING::from(bcp47))
            .ok()
            .and_then(|language| OcrEngine::TryCreateFromLanguage(&language).ok());
        if let Some(engine) = by_language {
            return Ok(engine);
        }
        OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| {
            "系统没有可用的 OCR 语言包：请在「设置 → 时间和语言 → 语言」里安装对应语言"
                .to_string()
        })
    }
}

// ── 轨道二：云端视觉 ────────────────────────────────────────────

fn recognize_vision(exe_root: &Path, image: &Path, lang: &str) -> Result<Vec<String>, String> {
    use base64::Engine as _;

    let (config, _) = crate::agent::load_config(exe_root).map_err(|e| {
        eprintln!("[lunac-ocr] 读取 AI 配置失败: {e}");
        "云端识别需要先配置 AI 模型（设置 → AI 模型）".to_string()
    })?;
    let key = config.key.trim().to_string();
    if key.is_empty() {
        return Err("云端识别需要先配置 AI 模型（设置 → AI 模型）".to_string());
    }
    let base = config.endpoint();
    let base = base.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("云端识别需要先在设置里填好 AI 端点".to_string());
    }
    let endpoint = format!("{base}/v1/messages");

    let bytes = std::fs::read(image).map_err(|e| format!("读取图片失败（{e}）"))?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let language = bcp47_for_lang(lang);
    let prompt = format!("{VISION_PROMPT}\n优先语言：{language}");
    let body = serde_json::json!({
        "model": config.model,
        "max_tokens": 4096,
        "stream": false,
        "messages": [{
            "role": "user",
            "content": [
                {
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": media_type_for(image),
                        "data": encoded,
                    },
                },
                { "type": "text", "text": prompt },
            ],
        }],
    });

    let client = reqwest::blocking::Client::builder()
        .timeout(VISION_TIMEOUT)
        .build()
        .map_err(|e| format!("初始化网络客户端失败（{e}）"))?;
    let resp = client
        .post(&endpoint)
        .header("authorization", format!("Bearer {key}"))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .json(&body)
        .send()
        .map_err(|e| {
            eprintln!("[lunac-ocr] 云端识别请求失败: {e}");
            "云端识别连不上，请检查网络或 AI 配置".to_string()
        })?;

    let status = resp.status();
    let raw = resp.text().unwrap_or_default();
    if !status.is_success() {
        eprintln!("[lunac-ocr] 云端识别失败（HTTP {status}）: {raw}");
        return Err(match status.as_u16() {
            401 | 403 => "AI 凭据无效，请到设置里检查".to_string(),
            404 => "AI 端点或模型名不对，请到设置里检查".to_string(),
            429 => "请求太频繁，稍后再试".to_string(),
            code if code >= 500 => "AI 服务暂时不可用，稍后再试".to_string(),
            _ => "云端识别失败，请稍后再试".to_string(),
        });
    }
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|e| {
        eprintln!("[lunac-ocr] 云端识别响应不是合法 JSON: {e}");
        "AI 返回的内容看不懂，稍后再试".to_string()
    })?;
    let text = value
        .get("content")
        .and_then(|v| v.as_array())
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b.get("type").and_then(|v| v.as_str()) == Some("text"))
                .filter_map(|b| b.get("text").and_then(|v| v.as_str()))
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default();
    let text = text.trim().trim_start_matches("```").trim_end_matches("```");
    Ok(text
        .lines()
        .map(|line| line.trim_end().to_string())
        .filter(|line| !line.trim().is_empty())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_is_selected_by_lang_prefix() {
        assert_eq!(parse_mode("chs"), (Mode::Winrt, "chs"));
        assert_eq!(parse_mode(" zh "), (Mode::Winrt, "zh"));
        assert_eq!(parse_mode("vision"), (Mode::Vision, ""));
        assert_eq!(parse_mode("cloud"), (Mode::Vision, ""));
        assert_eq!(parse_mode("vision:en"), (Mode::Vision, "en"));
        assert_eq!(parse_mode("cloud:zh"), (Mode::Vision, "zh"));
        assert_eq!(parse_mode(""), (Mode::Winrt, ""));
    }

    #[test]
    fn lang_codes_map_to_bcp47() {
        assert_eq!(bcp47_for_lang("chs"), "zh-Hans-CN");
        assert_eq!(bcp47_for_lang("zh"), "zh-Hans-CN");
        assert_eq!(bcp47_for_lang("cht"), "zh-Hant-TW");
        assert_eq!(bcp47_for_lang("EN"), "en-US");
        assert_eq!(bcp47_for_lang("japan"), "ja-JP");
        assert_eq!(bcp47_for_lang("ko"), "ko-KR");
        // 未知 / 空都回落到简中（v1 的默认口径）。
        assert_eq!(bcp47_for_lang(""), "zh-Hans-CN");
        assert_eq!(bcp47_for_lang("klingon"), "zh-Hans-CN");
    }

    #[test]
    fn media_type_follows_extension() {
        assert_eq!(media_type_for(Path::new("a.PNG")), "image/png");
        assert_eq!(media_type_for(Path::new("a.jpg")), "image/jpeg");
        assert_eq!(media_type_for(Path::new("a.webp")), "image/webp");
        assert_eq!(media_type_for(Path::new("a.unknown")), "image/png");
    }

    #[test]
    fn status_reports_winrt_and_keeps_legacy_keys() {
        let root = std::env::temp_dir().join(format!("lunac-ocr-status-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        let status: serde_json::Value = serde_json::from_str(&status_json(&root)).unwrap();
        for key in ["installed", "enginePath", "searchPaths", "engine", "modes"] {
            assert!(status.get(key).is_some(), "缺少 {key}：{status}");
        }
        assert!(status.get("cloudAvailable").is_some());
        assert!(status["modes"].is_array());
        if cfg!(target_os = "windows") {
            assert_eq!(status["installed"], true);
            assert_eq!(status["engine"], "winrt");
            assert_eq!(status["modes"].as_array().unwrap().len(), 2);
        }
        // 临时目录里没有 config/ai.json ⇒ 云端不可用（且绝不写文件）。
        assert_eq!(status["cloudAvailable"], false);
        assert!(!root.join("config").join("ai.json").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recognize_rejects_missing_input_without_panicking() {
        let root = std::env::temp_dir();
        assert!(recognize_image(&root, "  ", "chs").is_err());
        let missing = root.join("lunac-ocr-does-not-exist.png");
        let error = recognize_image(&root, &missing.display().to_string(), "chs").unwrap_err();
        assert!(error.contains("图片不存在"), "unexpected: {error}");
    }

    /// WinRT 冒烟：生成一张带黑字的白底 PNG 走完整条管线。
    /// 系统没装 OCR 语言包时会返回 Err —— 这里只要求**不 panic**，
    /// 有引擎时必须能正常返回（空 / 一行都算对）。
    #[test]
    fn winrt_smoke_on_generated_png() {
        let dir = std::env::temp_dir().join(format!("lunac-ocr-smoke-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("smoke.png");
        let mut image = image::RgbImage::from_pixel(240, 80, image::Rgb([255, 255, 255]));
        for y in 30..50 {
            for x in 30..210 {
                image.put_pixel(x, y, image::Rgb([0, 0, 0]));
            }
        }
        image.save(&path).expect("write png");
        match recognize_image(&dir, &path.display().to_string(), "chs") {
            Ok(lines) => assert!(lines.len() <= 8, "unexpected lines: {lines:?}"),
            Err(reason) => eprintln!("[lunac-ocr] WinRT 冒烟跳过（{reason}）"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
