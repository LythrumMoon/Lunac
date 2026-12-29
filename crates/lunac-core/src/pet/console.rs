use super::*;

// ══════════════════════════════════════════════════════════════════
//  独立控制台窗口（Item 5）
// ══════════════════════════════════════════════════════════════════

/// 确保桌宠显示并打开**独立控制台窗口**（`CONSOLE_HWND`，`?mode=console`）。
///
/// 与显示窗完全解耦：这里只起 / 唤醒控制台自己的窗口线程，**不移动也不缩放**
/// `PET_HWND` —— 用户拖动控制台标题栏、开关控制台，桌宠该在哪还在哪。
pub fn open_console() -> String {
    if PET_HWND.load(Ordering::SeqCst) == 0 {
        // 显示窗没开：先把它起起来（气泡 / 动作要落在显示窗上）。
        let _ = show();
    } else {
        // 显示窗存在但可能被 hide() 藏了、或者被别的窗口压住：这里**总是**抬一次。
        let root = exe_root();
        let mut cfg = load_config(&root);
        if !cfg.visible {
            cfg.visible = true;
            let _ = save_config(&root, &cfg);
        }
        // 被别的应用盖住时，光 ShowWindow 不会置前：WM_PET_SHOW 里会做
        // SW_SHOWNOACTIVATE + 抬 z 序。
        notify_window(WM_PET_SHOW, 0);
    }
    if CONSOLE_HWND.load(Ordering::SeqCst) == 0 {
        spawn_console();
    } else {
        // 控制台已存在：先抢前台权限，再让窗口线程 SW_RESTORE + 抬 z 序 + SetForegroundWindow。
        #[cfg(windows)]
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{
                AllowSetForegroundWindow, ASFW_ANY,
            };
            // 跨进程（Flutter → 桌宠窗）抢前台必须显式授权，否则 SetForegroundWindow 只闪任务栏。
            let _ = AllowSetForegroundWindow(ASFW_ANY);
        }
        notify_console(WM_PET_CONSOLE_SHOW, 0);
    }
    json!({ "ok": true, "open": true }).to_string()
}

/// 关掉控制台窗（`quit()` 与页面上的关闭按钮都走这里）。
pub(crate) fn close_console() {
    if CONSOLE_HWND.load(Ordering::SeqCst) != 0 {
        notify_console(WM_PET_CONSOLE_CLOSE, 0);
    }
}

pub(crate) fn spawn_console() {
    #[cfg(windows)]
    {
        let gen = CONSOLE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
        let spawned = std::thread::Builder::new()
            .name("lunac-pet-console".to_string())
            .spawn(move || {
                crate::log::info("[lunac-pet] 控制台窗线程启动");
                if let Err(e) = windows_host::run(windows_host::HostMode::Console, gen) {
                    crate::log::warn(format!("[lunac-pet] 控制台窗线程退出：{e}"));
                    set_error(format!("桌宠控制台启动失败：{e}"));
                    windows_host::clear_state(windows_host::HostMode::Console, gen);
                }
            });
        if spawned.is_err() {
            set_error("桌宠控制台线程创建失败");
        }
    }
    #[cfg(not(windows))]
    {
        set_error("当前平台还没有桌宠控制台实现（仅 Windows）");
    }
}

// ══════════════════════════════════════════════════════════════════
//  应用内目录选择器（`#picker`）的数据面
// ══════════════════════════════════════════════════════════════════

/// 主目录（Windows `%USERPROFILE%`，其它平台 `$HOME`）。
pub(crate) fn pet_home_dir() -> String {
    let home = if cfg!(windows) {
        std::env::var_os("USERPROFILE").map(std::path::PathBuf::from)
    } else {
        std::env::var_os("HOME").map(std::path::PathBuf::from)
    };
    match home {
        Some(path) => path.to_string_lossy().to_string(),
        None => String::new(),
    }
}

/// 空路径时落到的默认目录：当前模型的父目录 → 主目录 → 空串。
pub(crate) fn picker_default_dir() -> String {
    let root = exe_root();
    let cfg = load_config(&root);
    if !cfg.model.trim().is_empty() {
        if let Ok(dir) = pet_model_dir(&cfg.model) {
            return dir.to_string_lossy().to_string();
        }
    }
    pet_home_dir()
}

/// 一个目录下直接的 `*.model3.json` 文件名（排序后返回）。
pub(crate) fn model3_names_in(dir: &std::path::Path) -> Vec<String> {
    const CAP: usize = 200;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        if out.len() >= CAP {
            break;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if name.to_ascii_lowercase().ends_with(".model3.json") {
            out.push(name.to_string());
        }
    }
    out.sort_by_key(|name| name.to_ascii_lowercase());
    out
}

/// 目录选择器：列出 `path` 的快速访问 / 盘符 / 子目录 / 模型文件。
///
/// 返回 `{type:"dir-list", ok, path, parent, quick, drives, dirs, models, error}`。
/// 读不了的目录不让整个调用失败：`ok:false` + `error`，页面显示原因即可。
pub fn list_dir_json(path: &str) -> String {
    // 条目数 / 模型探测都只看到 200 个，超大目录不会因为这里卡住。
    const ENTRY_CAP: usize = 200;

    let mut target = path.trim().to_string();
    if target.is_empty() {
        target = picker_default_dir();
    }
    let dir = std::path::PathBuf::from(&target);
    let exists = !target.is_empty() && dir.is_dir();
    if !exists {
        target = picker_default_dir();
    }
    let dir = std::path::PathBuf::from(&target);
    let usable = !target.is_empty() && dir.is_dir();

    // 快速访问：只放真实存在的目录（与「此电脑」盘符同一口径）。
    let home = pet_home_dir();
    let mut quick: Vec<Value> = Vec::new();
    if !home.is_empty() {
        let base = std::path::PathBuf::from(&home);
        for (label, name) in [
            ("桌面", "Desktop"),
            ("下载", "Downloads"),
            ("文档", "Documents"),
            ("图片", "Pictures"),
            ("音乐", "Music"),
            ("视频", "Videos"),
        ] {
            let candidate = base.join(name);
            if candidate.is_dir() {
                quick.push(json!({
                    "label": label,
                    "path": candidate.to_string_lossy().to_string(),
                }));
            }
        }
    }
    // OneDrive 的位置由环境变量给出，不一定在主目录下。
    for key in ["OneDrive", "OneDriveConsumer"] {
        let Some(value) = std::env::var_os(key) else {
            continue;
        };
        let candidate = std::path::PathBuf::from(value);
        if candidate.is_dir() && !quick.iter().any(|item| item["label"] == "OneDrive") {
            quick.push(json!({
                "label": "OneDrive",
                "path": candidate.to_string_lossy().to_string(),
            }));
        }
    }

    let mut drives: Vec<String> = Vec::new();
    for code in b'A'..=b'Z' {
        let root = format!("{}:\\", code as char);
        if std::path::Path::new(&root).is_dir() {
            drives.push(root);
        }
    }

    let mut dirs: Vec<Value> = Vec::new();
    let mut models: Vec<String> = Vec::new();
    let mut error = String::new();
    if usable {
        match std::fs::read_dir(&dir) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    if dirs.len() >= ENTRY_CAP {
                        break;
                    }
                    // 每条自己兜底：NTFS junction / 无权限条目只跳过自己。
                    let path = entry.path();
                    if !path.is_dir() {
                        continue;
                    }
                    let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
                        continue;
                    };
                    let mut item_count = 0usize;
                    let mut has_model = false;
                    if let Ok(children) = std::fs::read_dir(&path) {
                        for child in children.flatten() {
                            if item_count >= ENTRY_CAP {
                                break;
                            }
                            item_count += 1;
                            let child_path = child.path();
                            if child_path.is_file() {
                                let lower = child_path
                                    .file_name()
                                    .and_then(|value| value.to_str())
                                    .map(|value| value.to_ascii_lowercase())
                                    .unwrap_or_default();
                                if lower.ends_with(".model3.json") {
                                    has_model = true;
                                }
                            }
                        }
                    }
                    dirs.push(json!({
                        "name": name,
                        "path": path.to_string_lossy().to_string(),
                        "hasModel": has_model,
                        "itemCount": item_count,
                    }));
                }
            }
            Err(e) => error = format!("读不了这个目录：{e}"),
        }
        dirs.sort_by_key(|item| {
            item["name"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase()
        });
        if error.is_empty() {
            models = model3_names_in(&dir);
        }
    } else if !target.is_empty() {
        error = "目录不存在".to_string();
    }

    let parent = match dir.parent() {
        Some(p) if usable => p.to_string_lossy().to_string(),
        _ => String::new(),
    };

    json!({
        "type": "dir-list",
        "ok": usable && error.is_empty(),
        "path": target,
        "parent": parent,
        "quick": quick,
        "drives": drives,
        "dirs": dirs,
        "models": models,
        "error": error,
    })
    .to_string()
}

