use super::*;

/// 静默整屏抓图（CMD-060 Item 6）：纯 Win32 GDI，不开任何系统浮层。
///
/// 旧实现走 `crate::ocr::capture_screen()`，那条路会拉起 `ms-screenclip:`（Windows
/// 截图工具）并轮询剪贴板 —— 桌宠每「看一眼屏幕」用户就被弹一次截图浮层，还会卡住
/// 桌面。这里改成：`GetDC(NULL)` 取屏幕 DC → 兼容位图 → `BitBlt(SRCCOPY)` →
/// `GetDIBits` 拿 32 位**自顶向下**的 BGRA，交给 `image` 编码成 PNG。
/// 落点：`<缓存>/media/pet-screen/pet-screen-<毫秒>.png`（与 `pet-tts/` 同目录体系）。
pub fn capture_screen_silent(root: &std::path::Path) -> Result<std::path::PathBuf, String> {
    // 隐私 / 零功耗（Wave 2）：用户离席或锁屏时**一帧都不抓** —— 抓屏是 OCR 与视觉
    // 模型的上游入口，这里早退，下游的识别与 Token 开销一起省掉。
    if is_user_away_or_locked(AWAY_IDLE_THRESHOLD_SECS) {
        return Err("用户离席或已锁屏，跳过本次看屏".to_string());
    }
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

// ── 离席 / 锁屏自动休眠（Wave 2）──────────────────────────────────

/// 离席判定的默认阈值：15 分钟（900 秒）。
pub const AWAY_IDLE_THRESHOLD_SECS: u64 = 900;

/// 用户此刻是不是**离席或锁屏**（两个判据任一命中即算）：
///
///   · **安全桌面**：`OpenInputDesktop` 打不开，或拿到的输入桌面不叫 `Default`
///     —— 锁屏 / UAC 弹窗 / 屏保切到 Winlogon 时正是这样；
///   · **空闲时长**：`GetLastInputInfo` 折算的系统空闲 ≥ `idle_threshold_secs`
///     （传 0 表示关掉这条判据，只判锁屏）。
///
/// 非 Windows 平台没有这两套 API，一律 `false`。
///
/// 判据用「输入桌面 + 系统空闲」而不是「屏保进程在不在」：前者是 Windows 自己的
/// 会话口径，用户换了屏保 / 关了屏保都一样准。
pub fn is_user_away_or_locked(idle_threshold_secs: u64) -> bool {
    #[cfg(windows)]
    {
        if secure_desktop_active() {
            return true;
        }
        if idle_threshold_secs == 0 {
            return false;
        }
        match idle_millis() {
            Some(idle) => idle >= idle_threshold_secs.saturating_mul(1000),
            // 取不到空闲时长（极少见）：不擅自判离席，宁可多看一眼也不能漏看。
            None => false,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = idle_threshold_secs;
        false
    }
}

/// 当前输入桌面是不是安全桌面（锁屏 / UAC）。`true` = 用户此刻看不到我们的桌宠。
#[cfg(windows)]
fn secure_desktop_active() -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn OpenInputDesktop(dw_flags: u32, f_inherit: i32, dw_desired_access: u32) -> isize;
        fn CloseDesktop(h_desktop: isize) -> i32;
        fn GetUserObjectInformationW(
            h_obj: isize,
            n_index: i32,
            pv_info: *mut core::ffi::c_void,
            n_length: u32,
            lpn_length_needed: *mut u32,
        ) -> i32;
    }
    /// `DESKTOP_READOBJECTS`：只要读到桌面名的权限就够，别多要。
    const DESKTOP_READOBJECTS: u32 = 0x0001;
    /// `UOI_NAME`：查对象名（输入桌面名，正常会话是 `Default`）。
    const UOI_NAME: i32 = 2;
    unsafe {
        let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desktop == 0 {
            // 打不开输入桌面：绝大多数情况就是站在 Winlogon 安全桌面上（已锁屏）。
            return true;
        }
        let mut buffer = [0u16; 64];
        let mut needed = 0u32;
        let ok = GetUserObjectInformationW(
            desktop,
            UOI_NAME,
            buffer.as_mut_ptr().cast::<core::ffi::c_void>(),
            std::mem::size_of_val(&buffer) as u32,
            &mut needed,
        ) != 0;
        let _ = CloseDesktop(desktop);
        if !ok {
            return true;
        }
        let len = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
        let name = String::from_utf16_lossy(&buffer[..len]);
        !name.eq_ignore_ascii_case("Default")
    }
}

/// 系统空闲了多久（毫秒）。取 `GetLastInputInfo`，与屏保 / 锁屏同一口径。
///
/// 这里自己声明 FFI 而不走 `windows` crate 的壳：`GetTickCount` 在
/// `Win32_System_SystemInformation` feature 下（本 crate 没开），而 `user32` /
/// `kernel32` 本来就随进程加载 —— 手写 extern 零新增依赖（与 `pet_perception.rs`
/// 同一路子，`GetTickCount` 的 32 位回绕用 `wrapping_sub` 化解）。
#[cfg(windows)]
fn idle_millis() -> Option<u64> {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct LastInputInfo {
        cbSize: u32,
        dwTime: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTickCount() -> u32;
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
    }
    let mut info = LastInputInfo {
        cbSize: std::mem::size_of::<LastInputInfo>() as u32,
        dwTime: 0,
    };
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return None;
    }
    let now = unsafe { GetTickCount() };
    Some(now.wrapping_sub(info.dwTime) as u64)
}

// ── OCR 本地 PII 脱敏（Wave 2）────────────────────────────────────

/// 脱敏后的占位串。
const PII_MASK: &str = "[REDACTED]";

/// 关键词之后找验证码的窗口（字符数）。
const CODE_LOOKAHEAD_CHARS: usize = 24;
/// 关键词之前找验证码的窗口（字符数）。
const CODE_LOOKBEHIND_CHARS: usize = 12;

/// 带「验证码」语义的关键词（ASCII 的按大小写不敏感 + 词边界匹配）。
const CODE_KEYWORDS: [&str; 5] = ["验证码", "校验码", "动态码", "code", "otp"];

/// Key / Token 前缀 → 前缀后至少还要有多少个密文字符才算「真是一把 key」。
///
/// 门槛定这么高是为了不误伤普通英文（`sk-` 后面跟着 8 个以上字母数字才动手）。
const SECRET_PREFIXES: [(&str, usize); 3] = [("sk-", 8), ("ghp_", 8), ("AIza", 10)];

/// **本地 PII 脱敏**：OCR 摘录交给云端模型之前，先把能认出来的敏感串抹成
/// `PII_MASK`。四条规则，纯函数、零网络、零依赖：
///
///   · **中国大陆手机号**：`1[3-9]` 开头的 11 位数字（前后不能粘着别的数字 / 字母）；
///   · **邮箱**：`name@domain.tld`（TLD 至少两位字母）；
///   · **4–8 位验证码**：必须伴随「验证码 / 校验码 / 动态码 / code / OTP」这类上下文
///     —— 关键词后面（`验证码：482913`）优先，其次前面（`482913 是您的验证码`）；
///     没有上下文刺激的裸数字（`共 1234 条`）**一律不动**；
///   · **API Key / Token**：`sk-…`、`ghp_…`、`AIza…`、`Bearer …`。
///
/// 普通中文、标点、普通数字原样保留。
pub fn redact_pii(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    // 顺序有讲究：先抹 token / key（最长、最不可能是普通文本），再抹邮箱，
    // 再抹手机号（11 位不会和 4–8 位的验证码打架），最后按上下文抹验证码。
    let out = redact_pass(text, find_bearer_token);
    let out = redact_pass(&out, find_api_key);
    let out = redact_pass(&out, find_email_address);
    let out = redact_pass(&out, find_cn_mobile);
    redact_pass(&out, find_verification_code)
}

/// 按「找一个 → 换掉 → 接着往后找」的节奏跑一条规则。
///
/// `find` 的语义：从下标 `scan` 之后找出**第一个**命中区间 `(start, end)`（字符下标）。
fn redact_pass(text: &str, find: fn(&[char], usize) -> Option<(usize, usize)>) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut emitted = 0usize;
    let mut scan = 0usize;
    while scan < chars.len() {
        match find(&chars, scan) {
            Some((start, end)) if start >= scan && end > start && end <= chars.len() => {
                out.extend(chars[emitted..start].iter());
                out.push_str(PII_MASK);
                emitted = end;
                scan = end;
            }
            _ => scan += 1,
        }
    }
    out.extend(chars[emitted..].iter());
    out
}

/// `chars[at..]` 是否以 `word` 开头（ASCII 大小写不敏感；中文按原样比）。
fn starts_with_word(chars: &[char], at: usize, word: &str) -> bool {
    let mut index = at;
    for expected in word.chars() {
        match chars.get(index) {
            Some(actual) if actual.eq_ignore_ascii_case(&expected) => index += 1,
            _ => return false,
        }
    }
    true
}

/// `at` 是不是一个词的起始（前面不是 ASCII 字母 / 数字）。
fn at_word_start(chars: &[char], at: usize) -> bool {
    at == 0 || !chars[at - 1].is_ascii_alphanumeric()
}

/// 密文字符：`sk-…` / `ghp_…` / `Bearer …` 里会出现的那些。
fn is_secret_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '=' | '+' | '/')
}

/// `Bearer <token>`：抹掉 token 本体，`Bearer ` 前缀留着（读起来还知道原本是什么）。
fn find_bearer_token(chars: &[char], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i < chars.len() {
        if at_word_start(chars, i) && starts_with_word(chars, i, "bearer") {
            let mut j = i + "bearer".len();
            if matches!(chars.get(j), Some(c) if c.is_whitespace()) {
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                let start = j;
                while j < chars.len() && is_secret_char(chars[j]) {
                    j += 1;
                }
                if j - start >= 8 {
                    return Some((start, j));
                }
            }
        }
        i += 1;
    }
    None
}

/// `sk-…` / `ghp_…` / `AIza…` 这类带固定前缀的 key。
fn find_api_key(chars: &[char], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i < chars.len() {
        if at_word_start(chars, i) {
            for (prefix, min_tail) in SECRET_PREFIXES {
                if !starts_with_word(chars, i, prefix) {
                    continue;
                }
                let head = i + prefix.chars().count();
                let mut j = head;
                while j < chars.len() && is_secret_char(chars[j]) {
                    j += 1;
                }
                if j - head >= min_tail {
                    return Some((i, j));
                }
            }
        }
        i += 1;
    }
    None
}

/// 邮箱本地段的合法字符。
fn is_email_local(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-')
}

/// 邮箱域名的合法字符。
fn is_email_domain(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '-')
}

/// `name@domain.tld`。
fn find_email_address(chars: &[char], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i < chars.len() {
        if chars[i] != '@' {
            i += 1;
            continue;
        }
        let mut start = i;
        while start > 0 && is_email_local(chars[start - 1]) {
            start -= 1;
        }
        let mut end = i + 1;
        while end < chars.len() && is_email_domain(chars[end]) {
            end += 1;
        }
        // 句末的 `.` / 连字符不算域名的一部分。
        while end > i + 1 && matches!(chars[end - 1], '.' | '-') {
            end -= 1;
        }
        let domain: String = chars[i + 1..end].iter().collect();
        let tld_ok = domain
            .rsplit('.')
            .next()
            .map(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()))
            .unwrap_or(false);
        if i > start && domain.contains('.') && tld_ok {
            return Some((start, end));
        }
        i += 1;
    }
    None
}

/// 中国大陆手机号：`1[3-9]` 开头的 **11 位**数字，且两侧不粘着别的数字 / 字母。
fn find_cn_mobile(chars: &[char], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i < chars.len() {
        if chars[i] == '1' && at_word_start(chars, i) {
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            let after_ok = j >= chars.len() || !chars[j].is_ascii_alphanumeric();
            if j - i == 11 && after_ok && matches!(chars[i + 1], '3'..='9') {
                return Some((i, j));
            }
        }
        i += 1;
    }
    None
}

/// `at` 处是不是某个验证码关键词（ASCII 关键词额外卡词边界，中文直接比）。
fn keyword_at(chars: &[char], at: usize, keyword: &str) -> bool {
    if !starts_with_word(chars, at, keyword) {
        return false;
    }
    if !keyword.is_ascii() {
        return true;
    }
    let after = at + keyword.chars().count();
    at_word_start(chars, at) && (after >= chars.len() || !chars[after].is_ascii_alphabetic())
}

/// `[start, end)` 里第一个「独立」的 4–8 位数字串（两侧不粘着别的数字）。
fn first_code_run(chars: &[char], start: usize, end: usize) -> Option<(usize, usize)> {
    let mut i = start;
    while i < end {
        if !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let run_start = i;
        while i < end && chars[i].is_ascii_digit() {
            i += 1;
        }
        if let Some(run) = code_run_at(chars, run_start, i) {
            return Some(run);
        }
    }
    None
}

/// `[start, end)` 里最后一个独立的 4–8 位数字串（中文短信的 `482913 是您的验证码`）。
fn last_code_run(chars: &[char], start: usize, end: usize) -> Option<(usize, usize)> {
    let mut found = None;
    let mut i = start;
    while i < end {
        if !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let run_start = i;
        while i < end && chars[i].is_ascii_digit() {
            i += 1;
        }
        if let Some(run) = code_run_at(chars, run_start, i) {
            found = Some(run);
        }
    }
    found
}

/// 一个数字串 `[start, end)` 够不够格当验证码：长度 4–8，且两侧不粘着别的数字。
fn code_run_at(chars: &[char], start: usize, end: usize) -> Option<(usize, usize)> {
    let bounded = (start == 0 || !chars[start - 1].is_ascii_digit())
        && (end >= chars.len() || !chars[end].is_ascii_digit());
    let len = end - start;
    if bounded && (4..=8).contains(&len) {
        Some((start, end))
    } else {
        None
    }
}

/// 从 `from` 往后 `span` 个字符以内、碰到换行就停的区间终点。
fn same_line_ahead(chars: &[char], from: usize, span: usize) -> usize {
    let limit = from.saturating_add(span).min(chars.len());
    let mut i = from;
    while i < limit {
        if matches!(chars[i], '\n' | '\r') {
            return i;
        }
        i += 1;
    }
    limit
}

/// 从 `at` 往前 `span` 个字符以内、碰到换行就停的区间起点。
fn same_line_behind(chars: &[char], at: usize, span: usize) -> usize {
    let mut start = at.saturating_sub(span);
    let mut i = start;
    while i < at {
        if matches!(chars[i], '\n' | '\r') {
            start = i + 1;
        }
        i += 1;
    }
    start
}

/// 带上下文的 4–8 位验证码。
fn find_verification_code(chars: &[char], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i < chars.len() {
        for keyword in CODE_KEYWORDS {
            if !keyword_at(chars, i, keyword) {
                continue;
            }
            let keyword_end = i + keyword.chars().count();
            // 先看关键词**后面**：`验证码：482913` / `code: 1234`。
            let ahead = same_line_ahead(chars, keyword_end, CODE_LOOKAHEAD_CHARS);
            if let Some(run) = first_code_run(chars, keyword_end, ahead) {
                return Some(run);
            }
            // 再看**前面**：`482913 是您的验证码`（中文短信的常见写法）。
            let behind = same_line_behind(chars, i, CODE_LOOKBEHIND_CHARS);
            if let Some(run) = last_code_run(chars, behind, i) {
                return Some(run);
            }
        }
        i += 1;
    }
    None
}

// ── 外网贴纸代理的「一跳」传输（Wave 2）─────────────────────────────
//
// `GET /api/pet/sticker/fetch` 的安全判定（协议白名单 / DNS 解析后的 IP 校验 /
// 重定向逐跳重验 / Magic Bytes）全部在 daemon 的 `routes/pet/sticker_proxy.rs`；
// 这里只提供「按给定 URL 取一跳字节」的能力 —— daemon crate 没有 HTTP / TLS
// 客户端依赖，而本 crate 本来就有 `reqwest::blocking`。

/// 单跳响应体的默认上限（5 MB）。
pub const REMOTE_FETCH_MAX_BYTES: usize = 5 * 1024 * 1024;

/// 一跳远端响应。
pub struct RemoteHop {
    /// HTTP 状态码。
    pub status: u16,
    /// `Location` 响应头（3xx 才有）。
    pub location: Option<String>,
    /// 响应体（超过上限直接报错，不会先把 5 MB 拉完再判断）。
    pub body: Vec<u8>,
}

/// 按 `url` 取**一跳**。
///
/// 三条纪律，都是为调用方那个 SSRF 校验服务的：
///   · **绝不跟随重定向**（`Policy::none()`）：`Location` 交回调用方，每一跳都要重新
///     过一遍协议 + DNS + IP 校验；
///   · **不用系统代理**（`no_proxy`）：代理会替我们重新解析 DNS，把 IP 白名单废掉；
///   · **钉住 IP**：`pinned` 是调用方已校验过的 `(域名, IP)`，堵住「校验时解析到公网、
///     真连的时候 DNS rebinding 到内网」的 TOCTOU。
pub fn fetch_remote_hop(
    url: &str,
    pinned: Option<(&str, std::net::SocketAddr)>,
    max_bytes: usize,
) -> Result<RemoteHop, String> {
    use std::io::Read;
    use std::time::Duration;

    let mut builder = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .user_agent(format!("lunac/{}", env!("CARGO_PKG_VERSION")));
    if let Some((host, addr)) = pinned {
        builder = builder.resolve(host, addr);
    }
    let client = builder
        .build()
        .map_err(|error| format!("HTTP 客户端创建失败：{error}"))?;
    let mut response = client
        .get(url)
        .send()
        .map_err(|error| format!("远端请求失败：{error}"))?;
    let status = response.status().as_u16();
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.to_string());
    // 3xx 的正文没有意义：只看 `Location`，也不为它浪费读取配额。
    if (300..400).contains(&status) {
        return Ok(RemoteHop {
            status,
            location,
            body: Vec::new(),
        });
    }
    let mut body = Vec::new();
    let mut chunk = vec![0u8; 16 * 1024];
    loop {
        let read = response
            .read(&mut chunk)
            .map_err(|error| format!("读取远端响应失败：{error}"))?;
        if read == 0 {
            break;
        }
        if body.len() + read > max_bytes {
            return Err(format!("远端资源超过上限（{max_bytes} 字节）"));
        }
        body.extend_from_slice(&chunk[..read]);
    }
    Ok(RemoteHop {
        status,
        location,
        body,
    })
}

#[cfg(test)]
mod pii_tests {
    use super::redact_pii;

    #[test]
    fn cn_mobile_numbers_are_redacted() {
        let redacted = redact_pii("联系电话 13812345678 请尽快回电");
        assert!(redacted.contains("[REDACTED]"), "{redacted}");
        assert!(!redacted.contains("13812345678"), "{redacted}");
        // 普通中文与标点原样保留。
        assert!(redacted.contains("联系电话"), "{redacted}");
        assert!(redacted.contains("请尽快回电"), "{redacted}");
    }

    #[test]
    fn email_addresses_are_redacted() {
        let redacted = redact_pii("发票请发到 zhang.san@example.com，谢谢。");
        assert!(redacted.contains("[REDACTED]"), "{redacted}");
        assert!(!redacted.contains("zhang.san@example.com"), "{redacted}");
        assert!(redacted.contains("发票请发到"), "{redacted}");
        // 邮箱后面紧跟中文句号：句号不能被一起吞掉。
        assert!(redacted.contains("谢谢。"), "{redacted}");
    }

    #[test]
    fn verification_codes_need_context() {
        // 有上下文：脱敏。
        let with_context = redact_pii("【示例】验证码 482913，5 分钟内有效");
        assert!(with_context.contains("[REDACTED]"), "{with_context}");
        assert!(!with_context.contains("482913"), "{with_context}");
        // 关键词在前（英文短信写法）。
        let english = redact_pii("Your code is 4821, do not share it.");
        assert!(english.contains("[REDACTED]"), "{english}");
        assert!(!english.contains("4821"), "{english}");
        // 关键词在后（中文短信常见写法）。
        let trailing = redact_pii("709355 是您的验证码，请勿泄露");
        assert!(trailing.contains("[REDACTED]"), "{trailing}");
        assert!(!trailing.contains("709355"), "{trailing}");
        // 没有上下文刺激的裸数字一律不动。
        let plain = "共 1234 条记录";
        assert_eq!(redact_pii(plain), plain);
    }

    #[test]
    fn api_keys_and_bearer_tokens_are_redacted() {
        let sk = redact_pii("OPENAI_API_KEY=sk-proj-AbCdEf1234567890xyz");
        assert!(!sk.contains("sk-proj-AbCdEf1234567890xyz"), "{sk}");
        assert!(sk.contains("OPENAI_API_KEY="), "{sk}");

        let ghp = redact_pii("token ghp_AbCdEf1234567890abcdefXYZ 已过期");
        assert!(!ghp.contains("ghp_AbCdEf1234567890abcdefXYZ"), "{ghp}");

        let google = redact_pii("key=AIzaSyD-1234567890abcdefgHIJK");
        assert!(!google.contains("AIzaSyD-1234567890abcdefgHIJK"), "{google}");

        let bearer = redact_pii("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig");
        assert!(bearer.contains("Bearer "), "{bearer}");
        assert!(!bearer.contains("eyJhbGciOiJIUzI1NiJ9"), "{bearer}");
    }

    #[test]
    fn ordinary_chinese_text_is_untouched() {
        for text in [
            "今天天气不错，适合写代码。",
            "正在编译 lunac-core（第 3 个错误）",
            "订单号 13800138000123 已发货",
            "",
        ] {
            assert_eq!(redact_pii(text), text, "不应改动：{text}");
        }
    }
}

