
// ── 文件对话框（导入 / 导出预设、挑卷积 IR）──────────────────────────
//
// v1 借 Tauri 的 dialog 插件；v2 是纯 C ABI，没有那层 ⇒ 直接调 Win32 的
// `GetOpenFileNameW` / `GetSaveFileNameW`（与 `music.rs::pick_playlist_file` /
// `convert.rs::pick_inputs` 同一条路，不引第三方对话框 crate）。
//
// 三条纪律：
//   ① 取消**不是错误**：返回 `canceled: true`，界面据此什么都不做；
//   ② 只选、不读、不校验 —— 校验一律交给 `preset_import_json` / `set_chain_json`
//      （面板不解析文件，避免把引擎那套判断再写一遍）；
//   ③ 非 Windows 平台返回 `canceled: false` + 一句原因（`flutter` 目前只有 Windows 端）。

#[cfg(windows)]
#[allow(unsafe_code)]
pub(super) fn pick_open_path(filter: &str, title: &str) -> Option<String> {
    unsafe {
        use windows::core::{PCWSTR, PWSTR};
        use windows::Win32::UI::Controls::Dialogs::{
            GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
            OPENFILENAMEW,
        };
        let filter: Vec<u16> = filter.encode_utf16().collect();
        let title: Vec<u16> = title.encode_utf16().collect();
        let mut buffer = vec![0u16; 4096];
        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            lpstrFilter: PCWSTR(filter.as_ptr()),
            lpstrFile: PWSTR(buffer.as_mut_ptr()),
            nMaxFile: buffer.len() as u32,
            lpstrTitle: PCWSTR(title.as_ptr()),
            Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };
        if !GetOpenFileNameW(&mut ofn).as_bool() {
            return None;
        }
        let len = buffer.iter().position(|c| *c == 0).unwrap_or(0);
        Some(String::from_utf16_lossy(&buffer[..len]))
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(super) fn pick_save_path(file_name: &str, ext: &str, title: &str) -> Option<String> {
    unsafe {
        use windows::core::{PCWSTR, PWSTR};
        use windows::Win32::UI::Controls::Dialogs::{
            GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
            OPENFILENAMEW,
        };
        let mut buffer = vec![0u16; 4096];
        for (slot, unit) in buffer.iter_mut().zip(file_name.encode_utf16()) {
            *slot = unit;
        }
        let title: Vec<u16> = title.encode_utf16().collect();
        let ext: Vec<u16> = ext.encode_utf16().chain(std::iter::once(0)).collect();
        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            lpstrFile: PWSTR(buffer.as_mut_ptr()),
            nMaxFile: buffer.len() as u32,
            lpstrTitle: PCWSTR(title.as_ptr()),
            lpstrDefExt: PCWSTR(ext.as_ptr()),
            Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };
        if !GetSaveFileNameW(&mut ofn).as_bool() {
            return None;
        }
        let len = buffer.iter().position(|c| *c == 0).unwrap_or(0);
        Some(String::from_utf16_lossy(&buffer[..len]))
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn picked(picked: Option<String>) -> String {
    match picked {
        Some(path) => serde_json::json!({
            "ok": true, "canceled": false, "path": path, "error": "",
        })
        .to_string(),
        None => serde_json::json!({
            "ok": false, "canceled": true, "path": "", "error": "",
        })
        .to_string(),
    }
}

/// 选一个预设文件（导入用）。返回 `{ok,canceled,path,error}`。
pub fn pick_preset_json() -> String {
    #[cfg(windows)]
    {
        picked(pick_open_path(
            "调音预设 (*.json)\0*.json\0所有文件 (*.*)\0*.*\0\0",
            "导入调音预设",
        ))
    }
    #[cfg(not(windows))]
    {
        fail("ERR_NO_DIALOG：这个平台没有系统文件对话框")
    }
}

/// 选导出的落盘位置（另存为）。返回 `{ok,canceled,path,error}`。
pub fn pick_export_json() -> String {
    #[cfg(windows)]
    {
        picked(pick_save_path("tuning-preset.json", "json", "导出调音预设"))
    }
    #[cfg(not(windows))]
    {
        fail("ERR_NO_DIALOG：这个平台没有系统文件对话框")
    }
}

/// 选一个卷积用的脉冲响应（WAV）。返回 `{ok,canceled,path,error}`。
///
/// 面板**不解析 WAV 头**：单声道 / 采样率一致这两条要拿到流的采样率才判得了，
/// 一并在提交那一次由引擎回错（见 docs/archive/ai-spec.md §4.6 的 P5-4 第 4 条）。
pub fn pick_ir_json() -> String {
    #[cfg(windows)]
    {
        picked(pick_open_path(
            "脉冲响应 (*.wav)\0*.wav\0所有文件 (*.*)\0*.*\0\0",
            "选择脉冲响应",
        ))
    }
    #[cfg(not(windows))]
    {
        fail("ERR_NO_DIALOG：这个平台没有系统文件对话框")
    }
}
