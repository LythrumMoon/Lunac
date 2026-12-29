//! C ABI 导出（08_record_pet）。

use super::*;

/// 记录一次「在 Lunac 里打开」（CMD-056）：所有交给 UI 的内置动作都要走这里。
///
/// 根目录已在 `run_action_impl` 开头初始化过，这里只是把「记录 + 忽略未知 id」
/// 收敛成一个调用点，避免每个分支各写一遍 `ensure_data_root(); recency::record(...)`。
pub fn record_launch(key: &str) {
    if key.is_empty() {
        return;
    }
    ensure_data_root();
    recency::record(key);
}

/// 释放 `lunac_search` 返回的字符串。空指针是安全的 no-op。
// 导出的 FFI 入口：指针所有权由 Dart 侧交出，这里已判空，签名不能改。
#[allow(clippy::not_unsafe_ptr_arg_deref)]
#[no_mangle]
pub extern "C" fn lunac_free_string(ptr: *mut c_char) {
    ffi_void_guard("lunac_free_string", || {
        if !ptr.is_null() {
            unsafe {
                drop(CString::from_raw(ptr));
            }
        }
    })
}

/// 单实例：1 = 本进程是首个实例；0 = 已有实例在跑（调用方 signal 后立即退出）。
///
/// 必须在创建 / 显示窗口之前调用（Dart `main()` 第一件事）—— 首个 Flutter 帧之前
/// 退出，窗口就不会闪一下。
#[no_mangle]
pub extern "C" fn lunac_single_instance_acquire() -> i32 {
    ffi_i32_guard("lunac_single_instance_acquire", || {
        if single_instance::acquire() {
            1
        } else {
            0
        }
    })
}

/// 第二个实例调用：通知已有实例把窗口唤出，然后自己退出。
#[no_mangle]
pub extern "C" fn lunac_single_instance_signal() {
    ffi_void_guard("lunac_single_instance_signal", || {
        let _ = single_instance::signal_existing();
    })
}

/// 启动全局热键（幂等；Windows 为 `RegisterHotKey`，Linux 暂为 no-op）。
#[no_mangle]
pub extern "C" fn lunac_hotkey_start() {
    ffi_void_guard("lunac_hotkey_start", || {
        hotkey::start(exe_dir().unwrap_or_else(|| PathBuf::from(".")));
    })
}

/// 绑定主窗句柄：之后热键 / 再启动一次会直接向主窗 `PostMessage`（事件驱动唤出，
/// 后台不再轮询）。句柄来自 runner 的 `lunac/wake` 通道。
#[no_mangle]
pub extern "C" fn lunac_set_host_window(hwnd: isize) {
    ffi_void_guard("lunac_set_host_window", || {
        hotkey::set_host_window(hwnd);
    })
}

/// 当前唤醒热键组合（`config/hotkey.json`；缺失 = 默认 `Ctrl+Alt+Space`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_hotkey_combo() -> *mut c_char {
    ffi_str_guard("lunac_hotkey_combo", || {
        let combo = match exe_dir() {
            Some(root) => hotkey::current_combo(&root),
            None => String::new(),
        };
        to_c_string(combo)
    })
}

/// 改唤醒热键：先换注册、成功才写 `config/hotkey.json`（失败会回滚旧键）。
///
/// 返回 0 成功 / 1 组合非法 / 2 注册失败（被占用）/ 3 热键线程不可用（含 Linux 未实现）。
#[no_mangle]
pub extern "C" fn lunac_hotkey_set(combo: *const c_char) -> i32 {
    ffi_i32_guard("lunac_hotkey_set", || {
        let combo = read_arg(combo);
        let Some(root) = exe_dir() else {
            return 3;
        };
        match hotkey::set_combo(&root, &combo) {
            Ok(()) => 0,
            Err((code, reason)) => {
                eprintln!("[lunac-hotkey] 改键失败: {reason}");
                code
            }
        }
    })
}

/// 取走待处理的热键按下次数（读一次即清零）。
///
/// Dart 侧轮询到 >0 就**切换**窗口显示状态（可见→隐藏，隐藏→显示并聚焦）。
#[no_mangle]
pub extern "C" fn lunac_wake_take() -> u32 {
    ffi_u32_guard("lunac_wake_take", hotkey::take_wake)
}

/// 取走待处理的「第二个实例启动」次数（读一次即清零）。
///
/// 与热键分开：这里只要求**显示并聚焦**，不切换（v1 同语义）。
#[no_mangle]
pub extern "C" fn lunac_activate_take() -> u32 {
    ffi_u32_guard("lunac_activate_take", hotkey::take_activate)
}

/// 当前默认搜索引擎（`google` / `bing` / `baidu`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_web_engine() -> *mut c_char {
    ffi_str_guard("lunac_web_engine", || {
        to_c_string(settings::current().to_string())
    })
}

/// 切换默认搜索引擎（`google` / `bing` / `baidu`，大小写不敏感）。
/// 返回 1 = 成功并已持久化到 `<exe 根>/config/search.json`；0 = 名字非法。
#[no_mangle]
pub extern "C" fn lunac_set_web_engine(name: *const c_char) -> i32 {
    ffi_i32_guard("lunac_set_web_engine", || {
        ensure_data_root();
        if settings::set(&read_arg(name)) {
            1
        } else {
            0
        }
    })
}

/// 自动更新配置：`{"checkOnStartup":bool,"autoInstall":bool}`（v1 `update.json` 同一格式）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_update_config() -> *mut c_char {
    ffi_str_guard("lunac_update_config", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                serde_json::json!({ "checkOnStartup": true, "autoInstall": true }).to_string(),
            );
        };
        let config = settings::update_config(&root);
        to_c_string(
            serde_json::json!({
                "checkOnStartup": config.check_on_startup,
                "autoInstall": config.auto_install,
            })
            .to_string(),
        )
    })
}

/// 写「自动更新」单个开关（两字段同真同假），返回 `{"ok":bool,"error":"…"}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_set_update_auto(on: i32) -> *mut c_char {
    ffi_str_guard("lunac_set_update_auto", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "无法定位可执行文件目录" }).to_string(),
            );
        };
        match settings::set_update_auto(&root, on != 0) {
            Ok(_) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 读系统剪贴板的文本（CF_UNICODETEXT；不可用 / 超长时返回空串）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
/// 只在「窗口被唤出」时调用一次（v1 同口径），不要轮询。
#[no_mangle]
pub extern "C" fn lunac_clipboard_text() -> *mut c_char {
    ffi_str_guard("lunac_clipboard_text", || {
        to_c_string(clipboard::text())
    })
}

/// 唤出时的剪贴板负载：文件（CF_HDROP）> 图片（CF_DIB / CF_DIBV5 → BMP）> 文本。
///
/// 返回 JSON 字符串（`kind` = `files` / `image` / `text` / `empty`），由 Rust 分配，
/// **调用方负责** `lunac_free_string`。只读系统剪贴板；任何失败降级为 `empty`。
#[no_mangle]
pub extern "C" fn lunac_clipboard_payload() -> *mut c_char {
    ffi_str_guard("lunac_clipboard_payload", || {
        to_c_string(clipboard_payload::read_json())
    })
}

/// 剪贴板里 CF_HDROP 的全部路径（JSON 字符串数组，v1 `read_clipboard_file_paths`）。
#[no_mangle]
pub extern "C" fn lunac_clipboard_file_paths() -> *mut c_char {
    ffi_str_guard("lunac_clipboard_file_paths", || {
        to_c_string(json_array(clipboard::file_paths()))
    })
}

/// 剪贴板里扩展名是图片的路径（JSON 数组，v1 `read_clipboard_files`）。
///
/// 唤出时若它非空，界面可插入「OCR / 图片」相关入口（附件泡泡前端改版阶段接入）。
#[no_mangle]
pub extern "C" fn lunac_clipboard_image_files() -> *mut c_char {
    ffi_str_guard("lunac_clipboard_image_files", || {
        to_c_string(json_array(clipboard::image_files()))
    })
}

/// 在资源管理器里定位一个文件 / 文件夹（`explorer /select,<path>`）。
/// 返回 0 = 已发起，1 = 参数非法，3 = 失败。
#[no_mangle]
pub extern "C" fn lunac_reveal_path(path: *const c_char) -> i32 {
    ffi_i32_guard("lunac_reveal_path", || {
        let path = read_arg(path);
        if path.trim().is_empty() || !reveal_path_ok(&path) {
            return 1;
        }
        // CMD-023（P1-15）：`explorer /select,` 起进程要几十到几百毫秒，
        // 在 FFI 里同步等就是「按下去没反应」—— 丢后台线程，立刻回 0。
        std::thread::spawn(move || {
            let _ = reveal_in_explorer(&path);
        });
        0
    })
}

/// 用系统默认程序打开一个 URL（设置面板「检查更新 → 前往下载」）。
///
/// 返回 0 = 已发起，1 = 空串 / 不是 http(s)，3 = 失败。
#[no_mangle]
pub extern "C" fn lunac_open_url(url: *const c_char) -> i32 {
    ffi_i32_guard("lunac_open_url", || {
        let url = read_arg(url);
        let trimmed = url.trim();
        if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
            return 1;
        }
        // CMD-023（P1-15）：起浏览器同样会阻塞（冷启动 + 默认浏览器的 UAC / 首启向导），
        // 这里只做参数校验，发起交给后台线程，立刻回 0。
        let owned = trimmed.to_string();
        std::thread::spawn(move || {
            let _ = open_url(&owned);
        });
        0
    })
}

/// 取文件 / 应用的 32×32 图标（`data:image/png;base64,...`）；取不到返回空串。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
/// **不要每次击键都调**：图标抽取要走 GDI（内部串行），Dart 侧按路径缓存，
/// 只为结果行首次出现时取一次。
#[no_mangle]
pub extern "C" fn lunac_app_icon(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_app_icon", || {
        let path = read_arg(path);
        if path.trim().is_empty() {
            return to_c_string(String::new());
        }
        to_c_string(lunac_indexer::icon::extract_icon_base64(&path).unwrap_or_default())
    })
}

// ── 内部实现 ─────────────────────────────────────────────────────

// ══════════════════════════════════════════════════════════════════
//  桌宠（v1 `pet.ts` 的窗口 / 形象那一半；见 `pet.rs`）
// ══════════════════════════════════════════════════════════════════
// 所有返回字符串由 Rust 分配，调用方负责 `lunac_free_string`。

/// 读桌宠配置（JSON；字段名与 v1 `lunac.pet.v1` 一致）。
#[no_mangle]
pub extern "C" fn lunac_pet_config() -> *mut c_char {
    ffi_str_guard("lunac_pet_config", || {
        ensure_data_root();
        to_c_string(pet::config_json())
    })
}

/// 合并保存配置（只传关心的字段），并通知已开的桌宠窗套用。
#[no_mangle]
pub extern "C" fn lunac_pet_apply(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_apply", || {
        ensure_data_root();
        to_c_string(pet::apply_json(&read_arg(json)))
    })
}

/// 合并保存「主动反应」配置（v1 `ProactiveCfg`：开关 / 间隔 / 每日上限 / 抓屏频次 /
/// 屏幕最小间隔 / 灵敏度），返回保存后的完整配置 JSON。
#[no_mangle]
pub extern "C" fn lunac_pet_set_proactive(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_set_proactive", || {
        ensure_data_root();
        to_c_string(pet::set_proactive_json(&read_arg(json)))
    })
}

/// 桌宠语音状态：配置 + GPT-SoVITS 服务 / 参考音色体检 + 一句原因。
///
/// 合成由外部 `gsv_server` 提供；本函数只做 HTTP 连通性与参数检查。
#[no_mangle]
pub extern "C" fn lunac_pet_voice_status() -> *mut c_char {
    ffi_str_guard("lunac_pet_voice_status", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(pet_voice::status_json(&root))
    })
}

/// 合并保存语音配置（只传关心的字段）；返回 `{ok, error, status}`。
#[no_mangle]
pub extern "C" fn lunac_pet_voice_set(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_voice_set", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(pet_voice::set_json(&root, &read_arg(json)))
    })
}

/// 朗读一段文本（GPT-SoVITS / gsv.cpp）；返回 `{ok, queued, error}`，播放后台进行。
#[no_mangle]
pub extern "C" fn lunac_pet_voice_speak(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_voice_speak", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(pet_voice::speak_json(&root, &read_arg(text)))
    })
}

/// 打开桌宠 / 点「启动服务」：自动拉起 gsv_server（有 Start.bat 优先用它）。
#[no_mangle]
pub extern "C" fn lunac_pet_voice_start() -> *mut c_char {
    ffi_str_guard("lunac_pet_voice_start", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(pet_voice::start_service_json(&root))
    })
}

/// 停掉由本进程启动的 gsv_server（换模型目录时用）。
#[no_mangle]
pub extern "C" fn lunac_pet_voice_stop() -> *mut c_char {
    ffi_str_guard("lunac_pet_voice_stop", || {
        to_c_string(pet_voice::stop_service_json())
    })
}

/// 选择参考音频（单选）；返回 `{ok, canceled, path}`。
#[no_mangle]
pub extern "C" fn lunac_pet_voice_pick_audio() -> *mut c_char {
    ffi_str_guard("lunac_pet_voice_pick_audio", || {
        to_c_string(pet_voice::pick_audio_json())
    })
}

/// 读桌宠旁挂文件（`kind`：`hotkeys` / `chains`）；返回 `{"ok":true,"text":...}`。
#[no_mangle]
pub extern "C" fn lunac_pet_side_read(
    model_path: *const c_char,
    kind: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_side_read", || {
        ensure_data_root();
        to_c_string(pet::read_side_json(
            &read_arg(model_path),
            &read_arg(kind),
        ))
    })
}

/// 写桌宠旁挂文件；返回 `{"ok":true,"path":...}`。
#[no_mangle]
pub extern "C" fn lunac_pet_side_write(
    model_path: *const c_char,
    kind: *const c_char,
    json: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_side_write", || {
        ensure_data_root();
        to_c_string(pet::write_side_json(
            &read_arg(model_path),
            &read_arg(kind),
            &read_arg(json),
        ))
    })
}

/// 只改一条热键的开关（`{"id","keys","name","enabled","action"}`）。
///
/// 返回 `{"ok":true,"hotkeys":[…整表…]}`。开关是「读盘 → 改这一条 → 写盘」，
/// 所以页面拿旧快照也不会把别条的开关带歪 —— 这是热键页唯一能改 `enabled` 的口子。
#[no_mangle]
pub extern "C" fn lunac_pet_hotkey_set_enabled(
    model_path: *const c_char,
    spec: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_hotkey_set_enabled", || {
        ensure_data_root();
        to_c_string(pet::set_hotkey_enabled_json(
            &read_arg(model_path),
            &read_arg(spec),
        ))
    })
}

/// 整表改热键开关（`{"enabled":false}` = 全部关闭）；返回 `{"ok":true,"hotkeys":[…]}`。
///
/// 给「导入进来的热键全是开的」这条老问题一个一次归零的口子。
#[no_mangle]
pub extern "C" fn lunac_pet_hotkeys_set_all(
    model_path: *const c_char,
    spec: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_hotkeys_set_all", || {
        ensure_data_root();
        to_c_string(pet::set_all_hotkeys_enabled_json(
            &read_arg(model_path),
            &read_arg(spec),
        ))
    })
}

/// 列出模型目录下全部 `*.motion3.json`；返回 `{"ok":true,"files":[{path,name}]}`。
#[no_mangle]
pub extern "C" fn lunac_pet_motion_files(model_path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_motion_files", || {
        ensure_data_root();
        to_c_string(pet::motion_files_json(&read_arg(model_path)))
    })
}

/// 新建一个动作文件（已存在则拒绝）；返回 `{"ok":true,"path":...}`。
#[no_mangle]
pub extern "C" fn lunac_pet_motion_write(
    model_path: *const c_char,
    name: *const c_char,
    contents: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_motion_write", || {
        ensure_data_root();
        to_c_string(pet::motion_write_json(
            &read_arg(model_path),
            &read_arg(name),
            &read_arg(contents),
        ))
    })
}

/// 删除一个动作文件。
#[no_mangle]
pub extern "C" fn lunac_pet_motion_delete(
    model_path: *const c_char,
    name: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_motion_delete", || {
        ensure_data_root();
        to_c_string(pet::motion_delete_json(
            &read_arg(model_path),
            &read_arg(name),
        ))
    })
}

/// 重命名一个动作文件（新名留在原目录）；返回 `{"ok":true,"path":...}`。
#[no_mangle]
pub extern "C" fn lunac_pet_motion_rename(
    model_path: *const c_char,
    from: *const c_char,
    to: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_motion_rename", || {
        ensure_data_root();
        to_c_string(pet::motion_rename_json(
            &read_arg(model_path),
            &read_arg(from),
            &read_arg(to),
        ))
    })
}

/// 递归列出模型目录下的 `*.exp3.json`（热键「重新导入」的回落数据源）。
#[no_mangle]
pub extern "C" fn lunac_pet_exp3_files(model_path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_exp3_files", || {
        ensure_data_root();
        to_c_string(pet::exp3_files_json(&read_arg(model_path)))
    })
}

/// 扫模型文件夹根（`model3` / `vtube` / `cdi3` 三类路径）。
#[no_mangle]
pub extern "C" fn lunac_pet_scan_folder(model_path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_scan_folder", || {
        ensure_data_root();
        to_c_string(pet::scan_folder_json(&read_arg(model_path)))
    })
}

/// 新建一个「模板动作」（CMD-035）：按参数 id 铺两点曲线，排除物理输出。
///
/// `ids` 是 JSON 数组字符串（参数 id 列表），`opts` 是 `{duration,value,includePhysics}`。
#[no_mangle]
pub extern "C" fn lunac_pet_motion_create(
    model_path: *const c_char,
    name: *const c_char,
    ids: *const c_char,
    opts: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_motion_create", || {
        ensure_data_root();
        let ids: Vec<String> = serde_json::from_str::<Vec<String>>(&read_arg(ids)).unwrap_or_default();
        let opts: serde_json::Value =
            serde_json::from_str(&read_arg(opts)).unwrap_or_else(|_| serde_json::json!({}));
        let duration = opts.get("duration").and_then(|v| v.as_f64()).unwrap_or(2.0);
        let value = opts.get("value").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let include_physics = opts
            .get("includePhysics")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        to_c_string(pet::motion_create_json(
            &read_arg(model_path),
            &read_arg(name),
            &ids,
            duration,
            value,
            include_physics,
        ))
    })
}

/// 单个动作的 `Meta` 段（动作页信息展示用）。
#[no_mangle]
pub extern "C" fn lunac_pet_motion_meta(
    model_path: *const c_char,
    name: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_motion_meta", || {
        ensure_data_root();
        to_c_string(pet::motion_meta_json(
            &read_arg(model_path),
            &read_arg(name),
        ))
    })
}

/// 读 `lunac.params.json` 的参数置顶表；返回 `{"ok":true,"params":[{id,value}]}`。
#[no_mangle]
pub extern "C" fn lunac_pet_params(model_path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_params", || {
        ensure_data_root();
        let model_path = read_arg(model_path);
        let params = pet::pet_model_dir_from_path(&model_path)
            .map(|dir| pet::read_params(&dir))
            .unwrap_or_default();
        to_c_string(serde_json::json!({ "ok": true, "params": params }).to_string())
    })
}

/// 写 `lunac.params.json`；`params` 是 `[{id,value}]` 的 JSON 数组字符串。
#[no_mangle]
pub extern "C" fn lunac_pet_params_save(model_path: *const c_char, params: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_params_save", || {
        ensure_data_root();
        let list: Vec<serde_json::Value> =
            serde_json::from_str(&read_arg(params)).unwrap_or_default();
        let model_path = read_arg(model_path);
        let result = match pet::pet_model_dir_from_path(&model_path) {
            Ok(dir) => pet::write_params(&dir, &list),
            Err(e) => Err(e),
        };
        to_c_string(
            match result {
                Ok(()) => serde_json::json!({ "ok": true }).to_string(),
                Err(e) => serde_json::json!({ "ok": false, "error": e }).to_string(),
            },
        )
    })
}

/// 单个动作的「循环常驻」开关；返回 `{"ok":true,"idleMotions":[...]}`。
#[no_mangle]
pub extern "C" fn lunac_pet_idle_motion(
    model_path: *const c_char,
    name: *const c_char,
    on: bool,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_idle_motion", || {
        ensure_data_root();
        to_c_string(pet::set_idle_motion_json(
            &read_arg(model_path),
            &read_arg(name),
            on,
        ))
    })
}
