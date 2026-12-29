use super::*;

/// 静默整屏抓图（CMD-060 Item 6）：纯 Win32 GDI，不开任何系统浮层。
///
/// 旧实现走 `crate::ocr::capture_screen()`，那条路会拉起 `ms-screenclip:`（Windows
/// 截图工具）并轮询剪贴板 —— 桌宠每「看一眼屏幕」用户就被弹一次截图浮层，还会卡住
/// 桌面。这里改成：`GetDC(NULL)` 取屏幕 DC → 兼容位图 → `BitBlt(SRCCOPY)` →
/// `GetDIBits` 拿 32 位**自顶向下**的 BGRA，交给 `image` 编码成 PNG。
/// 落点：`<缓存>/media/pet-screen/pet-screen-<毫秒>.png`（与 `pet-tts/` 同目录体系）。
pub fn capture_screen_silent(root: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let (width, height, pixels) = screen_bgra()?;
    save_screen_bgra(root, width, height, pixels)
}

/// 把一张 BGRA 全屏像素编码成 PNG 落到 `<缓存>/media/pet-screen/`。
///
/// 与抓屏本身分开：编码 / 落盘这段是纯函数，单测不必依赖「有可抓的桌面会话」
/// （CI / 无交互会话里 `BitBlt` 会直接失败，那不是本函数的错）。
pub fn save_screen_bgra(
    root: &std::path::Path,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
) -> Result<std::path::PathBuf, String> {
    if width == 0 || height == 0 {
        return Err("抓屏尺寸无效".to_string());
    }
    if pixels.len() != (width as usize) * (height as usize) * 4 {
        return Err("抓屏像素尺寸不匹配".to_string());
    }
    let dir = crate::paths::media_cache_dir(root).join("pet-screen");
    std::fs::create_dir_all(&dir).map_err(|e| format!("建抓屏目录失败：{e}"))?;
    let target = dir.join(format!("pet-screen-{}.png", now_millis()));
    // `screen_bgra` 已经把 BGRA 折成 RGBA 并补好不透明 alpha，这里直接编码。
    let buffer = image::RgbaImage::from_raw(width, height, pixels)
        .ok_or_else(|| "抓屏像素尺寸不匹配".to_string())?;
    buffer
        .save(&target)
        .map_err(|e| format!("写抓屏图片失败：{e}"))?;
    Ok(target)
}

/// 抓一张全屏 BGRA 像素（自顶向下，行优先）＋ 宽高。
#[cfg(windows)]
pub(crate) fn screen_bgra() -> Result<(u32, u32, Vec<u8>), String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        HGDIOBJ, SRCCOPY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    let width = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let height = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    if width <= 0 || height <= 0 {
        return Err("读不到屏幕尺寸".to_string());
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err("取屏幕 DC 失败".to_string());
        }
        // 每一条出口都要还句柄：GDI 句柄泄漏在常驻进程里迟早把 DC 配额吃光。
        let result = (|| -> Result<(u32, u32, Vec<u8>), String> {
            let mem = CreateCompatibleDC(Some(screen));
            if mem.is_invalid() {
                return Err("创建内存 DC 失败".to_string());
            }
            let bitmap = CreateCompatibleBitmap(screen, width, height);
            if bitmap.is_invalid() {
                let _ = DeleteDC(mem);
                return Err("创建兼容位图失败".to_string());
            }
            let previous = SelectObject(mem, HGDIOBJ(bitmap.0));
            let copied = BitBlt(
                mem, 0, 0, width, height, Some(screen), 0, 0, SRCCOPY,
            );
            let mut header = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    // 负高度 = 自顶向下：拿到的是第一行在前的像素，
                    // 与 `RgbaImage::from_raw` 的行序一致（不翻转）。
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut buffer = vec![0u8; (width as usize) * (height as usize) * 4];
            let lines = GetDIBits(
                mem,
                bitmap,
                0,
                height as u32,
                Some(buffer.as_mut_ptr() as *mut std::ffi::c_void),
                &mut header,
                DIB_RGB_COLORS,
            );
            // 先解绑再删位图：位图还选在 DC 里时 `DeleteObject` 会失败。
            let _ = SelectObject(mem, previous);
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(mem);
            if let Err(e) = copied {
                return Err(format!("抓屏位块传输失败：{e}"));
            }
            if lines == 0 {
                return Err("读取屏幕像素失败".to_string());
            }
            // BGRA → RGBA（`image` 的 `RgbaImage` 要 RGBA 顺序）。
            for pixel in buffer.chunks_exact_mut(4) {
                pixel.swap(0, 2);
                // GDI 给的 alpha 全是 0：PNG 里 0 alpha = 全透明，必须补成不透明。
                pixel[3] = 255;
            }
            Ok((width as u32, height as u32, buffer))
        })();
        let _ = ReleaseDC(None, screen);
        let _ = HWND::default();
        result
    }
}

#[cfg(not(windows))]
pub(crate) fn screen_bgra() -> Result<(u32, u32, Vec<u8>), String> {
    Err("当前平台没有原生抓屏实现（仅 Windows）".to_string())
}

/// 气泡「说一句」的四种形态（v1 `petBubble`）：整句 / 增量 / 结束 / 失败。
///
/// 四个口子只差一个 `type`，节奏由调用方决定（AI 回复是 `say` → `say-delta`*
/// → `say_done`；出错是 `say_error`）。返回值统一 `{ok, open}`，`ok` 就是
/// 「桌宠窗开着」（没开时值会丢 —— 没有窗就没有气泡，不攒）。
pub(crate) fn say_payload(value: Value) -> String {
    let open = PET_OPEN.load(Ordering::SeqCst);
    if open {
        // 走广播：显示窗画气泡，控制台的调试页也能看到同一句话（排障时不必来回切窗）。
        push_broadcast(false, value);
    }
    json!({ "ok": open, "open": open }).to_string()
}

/// 让桌宠在气泡里说一句完整的话（逐字输出）。
pub fn say(text: &str) -> String {
    say_payload(json!({ "type": "say", "text": text }))
}

/// 流式回复的一段增量（追加到气泡，不重播逐字动画）。
pub fn say_delta(text: &str) -> String {
    say_payload(json!({ "type": "say-delta", "text": text }))
}

/// 流式回复结束（去掉「思考中」）。
pub fn say_done() -> String {
    say_payload(json!({ "type": "say-done" }))
}

/// 流式回复失败（结束思考态并显示一句人话）。
pub fn say_error(text: &str) -> String {
    say_payload(json!({ "type": "say-error", "text": text }))
}

/// 弹出系统的「选择形象文件」对话框（v1 用 `@tauri-apps/plugin-dialog`，这里手写 Win32）。
/// 返回选中的绝对路径；取消 / 失败返回空串。
pub fn pick_file() -> String {
    #[cfg(windows)]
    unsafe {
        use windows::core::{PCWSTR, PWSTR};
        use windows::Win32::UI::Controls::Dialogs::{
            GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
            OPENFILENAMEW,
        };
        let filter: Vec<u16> = "形象图片 (*.png;*.jpg;*.jpeg;*.webp;*.gif)\0*.png;*.jpg;*.jpeg;*.webp;*.gif\0Live2D 模型 (*.model3.json)\0*.model3.json\0所有文件 (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
        let mut buffer = vec![0u16; 4096];
        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            lpstrFilter: PCWSTR(filter.as_ptr()),
            lpstrFile: PWSTR(buffer.as_mut_ptr()),
            nMaxFile: buffer.len() as u32,
            Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };
        if !GetOpenFileNameW(&mut ofn).as_bool() {
            return String::new();
        }
        let len = buffer.iter().position(|c| *c == 0).unwrap_or(0);
        String::from_utf16_lossy(&buffer[..len])
    }
    #[cfg(not(windows))]
    {
        String::new()
    }
}

pub fn model_info_json(path: &str) -> String {
    let info = read_model_info(std::path::Path::new(path));
    serde_json::to_string(&info).unwrap_or_else(|_| "{}".to_string())
}

