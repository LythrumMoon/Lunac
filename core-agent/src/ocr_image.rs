// ── OcrImage（CMD-113，2026-12-31）────────────────────────────────
//
// 为什么要有它：`ImageMeasure` 把「量像素」变成确定性调用，但「图里写了什么」仍然只能
// 靠模型看图猜 —— 截图里的报错文本、表格里的数字、界面上的标签，猜错的代价和猜坐标
// 一样高。这一件把「读字」也变成确定性调用：不 shell out、不下载外部引擎，直接用
// Windows 自带的 `Windows.Media.Ocr`（WinRT）。
//
// 输出 = 全文 + **每一行的像素包围盒**（`x/y/w/h`，取该行所有词 `BoundingRect()` 的并集）
// ⇒ 模型可以「先 OcrImage 读字拿坐标，再 ImageAnnotate 按坐标标注」。
//
// 与 `ImageMeasure` 完全同一条边界：只读一个**用户指定的**本地文件、纯本地、免审批
// （路径走 `tools::resolve_read_path` —— 与 `Read` 同一套工作区锁 / 禁读目录闸，
// 不新造第二套路径归一，否则「读禁目录」这类闸会在新工具上漏掉）。
//
// 实现参考 `app-flutter/rust/src/ocr.rs`（那边是 Flutter 宿主的 OCR 面板），
// 但**不新增任何 crate**：只给已有的 `windows 0.58` 打开 WinRT 相关 feature。

use std::path::Path;

use serde_json::Value;

use crate::tools::Ctx;

/// 对外入口（与其它工具同形：`(Ctx, 入参 JSON) -> 结果文本 / 人话错误`）。
pub fn run(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let raw = input
        .get("file_path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if raw.is_empty() {
        return Err("file_path is required".into());
    }
    let path = crate::tools::resolve_read_path(ctx, raw)?;
    // `language` 空串 / 缺省都按「不指定」处理（⇒ 用系统已装语言）。
    let language = input
        .get("language")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let report = ocr_file(&path, language)?;
    serde_json::to_string_pretty(&report).map_err(|e| format!("结果序列化失败：{e}"))
}

/// 纯识别入口（**不碰 `Ctx`**）：路径闸在 [`run`] 里做完，这里只管文件与像素。
///
/// 拆出来是为了单测能直接喂一个临时 PNG，不必造一整套 `Ctx`。
pub fn ocr_file(path: &Path, language: Option<&str>) -> Result<Value, String> {
    check_file(path)?;
    imp::ocr_file(path, language)
}

/// 非要是一个**已存在的文件**：目录 / 已被删除的路径都给一句能照着修的人话。
fn check_file(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err(format!(
            "图片不存在或不是文件：{}（可能已移动或删除）",
            path.display()
        ));
    }
    Ok(())
}

// ── Windows：系统自带的 WinRT OCR ───────────────────────────────

#[cfg(windows)]
mod imp {
    use std::path::Path;
    use std::sync::{Mutex, MutexGuard, Once};

    use serde_json::{json, Value};
    use windows::core::HSTRING;
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::BitmapDecoder;
    use windows::Media::Ocr::{OcrEngine, OcrLine};
    use windows::Storage::{FileAccessMode, StorageFile};
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

    /// 进程内只初始化一次 WinRT 套间。
    ///
    /// 为什么要 `Once`：agent 会把只读工具放进**并行批**里多条同跑（并发上限 4）。
    /// 每次调用各自 `RoInitialize` 再 `RoUninitialize`，在同一进程里反复进出套间，
    /// 会把后面还活着的 WinRT 对象一起拆掉 —— 2026-12-05 的进程级崩溃
    /// （agent.exe, 0xC0000005, offset 0x371477）就发生在「并行批 2 条：OcrImage, OcrImage」。
    static INIT: Once = Once::new();

    /// 把 WinRT 调用串起来：`StorageFile` / `BitmapDecoder` / `OcrEngine` 的异步对象
    /// 不保证跨线程并发安全，这里宁可牺牲并行也不能让后端整个消失。
    static SERIAL: Mutex<()> = Mutex::new(());

    fn winrt_gate() -> MutexGuard<'static, ()> {
        // 前一次调用若 panic 把锁毒化了，这里直接接管 —— 崩过一次也要能继续用。
        SERIAL.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn ocr_file(path: &Path, language: Option<&str>) -> Result<Value, String> {
        // `StorageFile` 只认标准路径：先规范化，再去掉 `\\?\` 扩展前缀
        // （与 `app-flutter/rust/src/ocr.rs` 的 `plain_windows_path` 同一口径）。
        let canonical = path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let plain = plain_windows_path(&canonical);

        // WinRT 激活要求调用线程已初始化 COM 套间。MTA + 进程内只做一次，
        // 且**永不** `RoUninitialize`：套间跟着进程活，短命线程退出时收走它
        // 会把别人手里的 WinRT 对象变成野指针。
        let _gate = winrt_gate();
        INIT.call_once(|| {
            let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        });
        recognize(&plain, language)
    }

    /// 去掉 Windows 的 `\\?\` 扩展前缀 —— `StorageFile` 只认标准路径。
    fn plain_windows_path(path: &Path) -> String {
        let text = path.display().to_string();
        match text.strip_prefix(r"\\?\") {
            Some(stripped) => stripped.to_string(),
            None => text,
        }
    }

    fn recognize(plain: &str, language: Option<&str>) -> Result<Value, String> {
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(plain))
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

        let engine = create_engine(language)?;
        let ocr = engine
            .RecognizeAsync(&bitmap)
            .and_then(|op| op.get())
            .map_err(|e| format!("系统 OCR 识别失败（{e}）"))?;

        let lines = ocr
            .Lines()
            .map_err(|e| format!("读取识别结果失败（{e}）"))?;
        let count = lines
            .Size()
            .map_err(|e| format!("读取识别行数失败（{e}）"))?;
        let mut texts: Vec<String> = Vec::with_capacity(count as usize);
        let mut rows: Vec<Value> = Vec::with_capacity(count as usize);
        for index in 0..count {
            let line = lines
                .GetAt(index)
                .map_err(|e| format!("读取识别行失败（{e}）"))?;
            let text = line
                .Text()
                .map(|value| value.to_string())
                .unwrap_or_default();
            let (x, y, w, h) = union_of_words(&line)?;
            texts.push(text.clone());
            // 坐标是**解码后图片的绝对像素**，与 `ImageMeasure` / `ImageAnnotate` 同一口径。
            rows.push(json!({ "text": text, "x": x, "y": y, "w": w, "h": h }));
        }

        Ok(json!({
            "engine": "winrt",
            "file": plain,
            "text": texts.join("\n"),
            "lines": rows,
        }))
    }

    /// 一行的包围盒 = 该行所有词 `BoundingRect()` 的**并集**。
    ///
    /// `OcrLine` 本身没有 `BoundingRect`（WinRT 只给到词一级），所以必须自己合。
    /// 行里没有词时（理论上不会发生）返回全 0 的矩形，而不是 `f32::MAX` 那种脏值。
    fn union_of_words(line: &OcrLine) -> Result<(f32, f32, f32, f32), String> {
        let words = line.Words().map_err(|e| format!("读取识别词失败（{e}）"))?;
        let count = words
            .Size()
            .map_err(|e| format!("读取识别词数失败（{e}）"))?;
        // `(x0, y0, x1, y1)`：左上 / 右下两个端点。
        let mut bounds: Option<(f32, f32, f32, f32)> = None;
        for index in 0..count {
            let rect = words
                .GetAt(index)
                .and_then(|word| word.BoundingRect())
                .map_err(|e| format!("读取词包围盒失败（{e}）"))?;
            bounds = Some(match bounds {
                None => (rect.X, rect.Y, rect.X + rect.Width, rect.Y + rect.Height),
                Some((x0, y0, x1, y1)) => (
                    x0.min(rect.X),
                    y0.min(rect.Y),
                    x1.max(rect.X + rect.Width),
                    y1.max(rect.Y + rect.Height),
                ),
            });
        }
        let (x0, y0, x1, y1) = bounds.unwrap_or((0.0, 0.0, 0.0, 0.0));
        Ok((x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)))
    }

    /// 优先按 `language` 建引擎（如 `zh-Hans-CN` / `en-US`）；该语言包没装时
    /// 退回「用户配置语言」（系统已装的那几个）。两条都不通 ⇒ 一句能照着修的人话。
    fn create_engine(language: Option<&str>) -> Result<OcrEngine, String> {
        let by_language = language
            .filter(|tag| !tag.trim().is_empty())
            .and_then(|tag| Language::CreateLanguage(&HSTRING::from(tag)).ok())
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

// ── 非 Windows：明确拒绝（不假装成功，也不 panic）───────────────

#[cfg(not(windows))]
mod imp {
    use std::path::Path;

    use serde_json::Value;

    pub fn ocr_file(_path: &Path, _language: Option<&str>) -> Result<Value, String> {
        Err("OcrImage 需要 Windows 自带的 WinRT OCR（Windows.Media.Ocr）；当前平台没有这个引擎"
            .to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 最小 `Ctx`（与 `lsp.rs` / `tools.rs` 的 `test_ctx` 同形；只给这里用到的字段赋值）。
    fn test_ctx(root: &Path) -> crate::tools::Ctx {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        crate::tools::Ctx {
            cwd: root.to_path_buf(),
            add_dirs: Vec::new(),
            read_only: false,
            locked: false,
            deny_read_dirs: Vec::new(),
            worktree: Arc::new(Mutex::new(None)),
            workspace: Arc::new(Mutex::new(None)),
            plan_phase: Arc::new(AtomicBool::new(false)),
            tool_output: None,
            shell_control: None,
            memory_scope: crate::tools::MemoryScope::Global,
            skill_scope: None,
            read_cache: Default::default(),
        read_seq: Default::default(),
            read_ledger: Default::default(),
            session_allowed_roots: Default::default(),
        }
    }

    #[test]
    fn missing_file_path_is_rejected() {
        let ctx = test_ctx(Path::new("."));
        let error = run(&ctx, &json!({})).unwrap_err();
        assert!(error.contains("file_path"), "unexpected: {error}");
        // 纯空白同样算「没给」。
        assert!(run(&ctx, &json!({ "file_path": "   " })).is_err());
    }

    #[test]
    fn non_existent_file_is_rejected() {
        let ctx = test_ctx(Path::new("."));
        let missing = std::env::temp_dir().join(format!(
            "lunac-ocrimage-{}-does-not-exist.png",
            std::process::id()
        ));
        let input = json!({ "file_path": missing.display().to_string() });
        let error = run(&ctx, &input).unwrap_err();
        assert!(error.contains("不存在"), "unexpected: {error}");
        // 纯函数入口同一判据（且不 panic）。
        assert!(ocr_file(&missing, None).is_err());
    }

    /// WinRT 冒烟：生成一张带黑块的白底 PNG，走完整条管线。
    ///
    /// 断言只要求**结构对**（不校验识别出几个字 —— 引擎对纯色块的判定不该进单测）。
    /// 系统没装 OCR 语言包时会返回 Err，那种环境问题不该让 CI 变红。
    #[cfg(windows)]
    #[test]
    fn winrt_smoke_on_generated_png() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "lunac-ocrimage-{}-{seq}.png",
            std::process::id()
        ));
        let mut image: ::image::RgbImage =
            ::image::ImageBuffer::from_pixel(240, 80, ::image::Rgb([255, 255, 255]));
        for y in 30..50 {
            for x in 30..210 {
                image.put_pixel(x, y, ::image::Rgb([0, 0, 0]));
            }
        }
        image.save(&path).expect("写测试图");

        let report = ocr_file(&path, None).expect("WinRT OCR 应该能认出这张 PNG");
        assert_eq!(report["engine"], json!("winrt"));
        // `file` 是**规范路径去掉 `\\?\`** 之后的那条（`StorageFile` 只认标准路径）——
        // 这里只断言「是那张图、且没有扩展前缀」，不跟 `canonicalize` 的写法绑死
        // （Windows 上它给的是 `\\?\C:\...`，大小写也可能不同）。
        let file = report["file"].as_str().expect("file 必须是字符串");
        assert!(!file.starts_with(r"\\?\"), "残留扩展前缀：{file}");
        assert!(file.ends_with(&format!("-{seq}.png")), "路径不对：{file}");
        assert!(report["text"].is_string(), "text 必须是字符串：{report}");
        let lines = report["lines"].as_array().expect("lines 必须是数组");
        for line in lines {
            for key in ["text", "x", "y", "w", "h"] {
                assert!(line.get(key).is_some(), "行里缺 {key}：{line}");
            }
        }

        let _ = std::fs::remove_file(&path);
    }

    /// 并发回归：并行批里同时来两条 `OcrImage` 不能把进程带走。
    ///
    /// 2026-12-05 agent.exe 当场 0xC0000005（宿主日志最后一行正是
    /// 「只读工具并行批 2 条：OcrImage, OcrImage」）：当时每次调用各自
    /// `RoInitialize` + `RoUninitialize`，把别的调用还活着的 WinRT 对象拆了。
    /// 修法是进程内只初始化一次 + 全程串行；本测试就是那条崩溃的复现路径 ——
    /// 若退回旧写法，跑这条会直接崩掉测试进程，而不是安静地返回 Err。
    #[cfg(windows)]
    #[test]
    fn concurrent_ocr_calls_do_not_kill_the_process() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "lunac-ocrimage-concurrent-{}-{seq}.png",
            std::process::id()
        ));
        let mut image: ::image::RgbImage =
            ::image::ImageBuffer::from_pixel(240, 80, ::image::Rgb([255, 255, 255]));
        for y in 30..50 {
            for x in 30..210 {
                image.put_pixel(x, y, ::image::Rgb([0, 0, 0]));
            }
        }
        image.save(&path).expect("写测试图");

        let mut handles = Vec::new();
        for _ in 0..4 {
            let target = path.clone();
            handles.push(std::thread::spawn(move || ocr_file(&target, None)));
        }
        // 只要进程活着走到这里就已经是回归通过；再顺手确认结果不是「乱码般的 Err」。
        for handle in handles {
            match handle.join().expect("OCR 线程不该 panic") {
                Ok(report) => assert_eq!(report["engine"], json!("winrt")),
                // 没装 OCR 语言包的环境（CI）允许 Err，但必须是那句人话。
                Err(message) => assert!(
                    message.contains("OCR"),
                    "并发调用返回了意外错误：{message}"
                ),
            }
        }

        let _ = std::fs::remove_file(&path);
    }
}
