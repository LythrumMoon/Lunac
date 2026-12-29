//! C ABI 导出（09_pet_mcp）。

use super::*;

/// 让桌宠在气泡里说一句话（逐字输出；AI 回复 / 主动搭话复用）。
#[no_mangle]
pub extern "C" fn lunac_pet_say(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_say", || {
        ensure_data_root();
        to_c_string(pet::say(&read_arg(text)))
    })
}

/// 流式回复的一段增量（追加到气泡，不重播逐字动画）。
#[no_mangle]
pub extern "C" fn lunac_pet_say_delta(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_say_delta", || {
        ensure_data_root();
        to_c_string(pet::say_delta(&read_arg(text)))
    })
}

/// 流式回复结束（去掉「思考中」）。
#[no_mangle]
pub extern "C" fn lunac_pet_say_done() -> *mut c_char {
    ffi_str_guard("lunac_pet_say_done", || {
        ensure_data_root();
        to_c_string(pet::say_done())
    })
}

/// 流式回复失败（结束思考态并显示错误）。
#[no_mangle]
pub extern "C" fn lunac_pet_say_error(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_say_error", || {
        ensure_data_root();
        to_c_string(pet::say_error(&read_arg(text)))
    })
}

#[no_mangle]
pub extern "C" fn lunac_pet_request_core_ids() -> *mut c_char {
    ffi_str_guard("lunac_pet_request_core_ids", || {
        ensure_data_root();
        to_c_string(pet::request_core_ids())
    })
}

/// 播放 `Lunac` 合成组里的第 `index` 个动作（行号 = `list_motion_files` 顺序）。
#[no_mangle]
pub extern "C" fn lunac_pet_play_motion(index: u32) -> *mut c_char {
    ffi_str_guard("lunac_pet_play_motion", || {
        ensure_data_root();
        to_c_string(pet::play_motion(index))
    })
}

/// AI 工具动作桥（CMD-035 Item 4）：把 `PetControl` 的一次调用转成桌宠窗的 `ai-action`。
///
/// `action` 是 `auto` / `motion` / `param` / `expression` / `chain` / `hotkey` 之一，
/// `name` 是词表里的名字（热键键串 / 动作名 / 动作链名 / 参数 id / 表情名），
/// `value` 只有 `param`（参数值）与 `expression`（0 = 关）用得到，NaN 表示「不带」。
///
/// 页面侧解析不到就静默（名字来自 AI，可能已过时），所以这里的 `ok` 只表示
/// 「消息已投出」而不是「动作真的命中了」。
#[no_mangle]
pub extern "C" fn lunac_pet_ai_action(
    action: *const c_char,
    name: *const c_char,
    value: f64,
) -> *mut c_char {
    ffi_str_guard("lunac_pet_ai_action", || {
        ensure_data_root();
        to_c_string(pet::ai_action_json(
            &read_arg(action),
            &read_arg(name),
            value,
        ))
    })
}

/// 读模型的物理输出参数 id（新建动作模板默认排除它们）。
#[no_mangle]
pub extern "C" fn lunac_pet_physics_outputs(model_path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_physics_outputs", || {
        ensure_data_root();
        to_c_string(pet::physics_outputs_json(&read_arg(model_path)))
    })
}

/// 显示桌宠（首次调用会起窗口线程）。
#[no_mangle]
pub extern "C" fn lunac_pet_show() -> *mut c_char {
    ffi_str_guard("lunac_pet_show", || {
        ensure_data_root();
        to_c_string(pet::show())
    })
}

/// 显示桌宠并打开**站内控制台**（WebView 里的形象 / 热键 / 调试）。
#[no_mangle]
pub extern "C" fn lunac_pet_open_console() -> *mut c_char {
    ffi_str_guard("lunac_pet_open_console", || {
        ensure_data_root();
        to_c_string(pet::open_console())
    })
}

/// 隐藏桌宠（保留窗口与渲染器）。
#[no_mangle]
pub extern "C" fn lunac_pet_hide() -> *mut c_char {
    ffi_str_guard("lunac_pet_hide", || {
        ensure_data_root();
        to_c_string(pet::hide())
    })
}

/// 退出桌宠（销毁窗口与 WebView2）。
#[no_mangle]
pub extern "C" fn lunac_pet_quit() -> *mut c_char {
    ffi_str_guard("lunac_pet_quit", || {
        ensure_data_root();
        to_c_string(pet::quit())
    })
}

/// 鼠标穿透（v1 口径：只能从控制台控制）。
///
/// CMD-023（P1-15）：参数类型必须与 Dart 侧 `callBoolArg` 的 C 签名对齐 ——
/// `pet.dart` 的 `_BoolArgC = Pointer<Utf8> Function(Bool)`，而 `dart:ffi` 的
/// `Bool` 是 **1 字节 `Uint8`**（`sizeof(Bool) == 1`）。Rust 的 `bool` 也是 1 字节，
/// 但按 ABI 传 `bool` 属于「未定义布局」，官方要求用整数类型 —— 所以收 `u8`，
/// 再按 `!= 0` 转成布尔。
#[no_mangle]
pub extern "C" fn lunac_pet_set_click_through(on: u8) -> *mut c_char {
    ffi_str_guard("lunac_pet_set_click_through", || {
        ensure_data_root();
        to_c_string(pet::set_click_through(on != 0))
    })
}

/// 置顶开关（参数宽度同 `lunac_pet_set_click_through`）。
#[no_mangle]
pub extern "C" fn lunac_pet_set_topmost(on: u8) -> *mut c_char {
    ffi_str_guard("lunac_pet_set_topmost", || {
        ensure_data_root();
        to_c_string(pet::set_topmost(on != 0))
    })
}

/// 重置桌宠窗位置（清掉记住的坐标，回到主屏右下）。
#[no_mangle]
pub extern "C" fn lunac_pet_reset_position() -> *mut c_char {
    ffi_str_guard("lunac_pet_reset_position", || {
        ensure_data_root();
        to_c_string(pet::reset_position())
    })
}

/// 运行时状态 JSON：`{open, error}`。
#[no_mangle]
pub extern "C" fn lunac_pet_state() -> *mut c_char {
    ffi_str_guard("lunac_pet_state", || {
        to_c_string(pet::state_json())
    })
}

/// 取事件队列（JSON 数组）并清空。Dart 侧用定时器轮询
/// （右键菜单「打开控制台」、滚轮缩放、窗口关闭都从这里来）。
#[no_mangle]
pub extern "C" fn lunac_pet_poll() -> *mut c_char {
    ffi_str_guard("lunac_pet_poll", || {
        to_c_string(pet::poll_events())
    })
}

/// 系统的「选择形象文件」对话框。返回绝对路径；取消 / 失败返回空串。
#[no_mangle]
pub extern "C" fn lunac_pet_pick_file() -> *mut c_char {
    ffi_str_guard("lunac_pet_pick_file", || {
        to_c_string(pet::pick_file())
    })
}

/// 导入**整个模型文件夹**（递归找 `*.model3.json`，校验并写回配置）。
/// 返回 `{ok, model, info, scan, count}`；失败带 `error`。
#[no_mangle]
pub extern "C" fn lunac_pet_import_model_folder(dir: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_import_model_folder", || {
        ensure_data_root();
        to_c_string(pet::import_model_folder(&read_arg(dir)))
    })
}

/// 校验 `*.model3.json`（控制台导入前用）。返回 `pet::ModelInfo` 的 JSON。
#[no_mangle]
pub extern "C" fn lunac_pet_model_info(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_model_info", || {
        to_c_string(pet::model_info_json(&read_arg(path)))
    })
}

/// 「模型调试」一条指令（表情 / 参数）。返回 `{ ok, error, open }`。
#[no_mangle]
pub extern "C" fn lunac_pet_debug(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_debug", || {
        to_c_string(pet::debug_json(&read_arg(json)))
    })
}

/// 起定时任务调度线程（幂等：重复调用是无操作）。App 启动时调一次。
#[no_mangle]
pub extern "C" fn lunac_cron_start() {
    ffi_void_guard("lunac_cron_start", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        cron::start_scheduler(root);
    })
}

/// 定时任务列表（定义 + 运行态 + `schedulerAlive`）。返回 JSON 字符串。
#[no_mangle]
pub extern "C" fn lunac_cron_list() -> *mut c_char {
    ffi_str_guard("lunac_cron_list", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(cron::list_json(&root))
    })
}

/// 立即运行一条 job（阻塞到跑完；Dart 侧用 `Isolate.run` 调用）。
/// 返回 `{ ok, error, job }`。
#[no_mangle]
pub extern "C" fn lunac_cron_run_now(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_cron_run_now", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(cron::run_now(&root, &read_arg(id)))
    })
}

/// 前端忙态（流式对话开始 / 结束）。调度器看到忙就记 `skipped_busy`，不排队。
#[no_mangle]
pub extern "C" fn lunac_cron_set_busy(busy: i32) {
    ffi_void_guard("lunac_cron_set_busy", || {
        cron::set_busy(busy != 0);
    })
}

/// 逐 job 的「无人值守可写」授权（只有用户二次确认后才能打开）。
/// 返回 `{ ok, error, writeAccess }`。
#[no_mangle]
pub extern "C" fn lunac_cron_set_write_access(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_cron_set_write_access", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let id = value
            .get("id")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        let allow = value
            .get("allow")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        to_c_string(cron::set_write_access(&root, id, allow))
    })
}

/// 启用 / 停用一条定时任务（前端入口）。入参 `{"id":"cron_x","enabled":true}`；
/// 返回 `{ ok, error, enabled }`。重新启用会清掉「自动停用」与连续失败并重排下一次。
#[no_mangle]
pub extern "C" fn lunac_cron_set_enabled(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_cron_set_enabled", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let id = value
            .get("id")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        let enabled = value
            .get("enabled")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        to_c_string(cron::set_enabled(&root, id, enabled))
    })
}

/// 起任务队列 worker（幂等；App 启动时调一次）。与定时任务共用「同时只跑一个」单飞闸。
#[no_mangle]
pub extern "C" fn lunac_tasks_start() {
    ffi_void_guard("lunac_tasks_start", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        task_queue::start_worker(root);
    })
}

/// 任务队列快照（`{ok, reason, items:[…]}`）。返回 JSON 字符串。
#[no_mangle]
pub extern "C" fn lunac_tasks_list() -> *mut c_char {
    ffi_str_guard("lunac_tasks_list", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(task_queue::snapshot_json(&root))
    })
}

/// 取消一条**排队中**的任务。入参 `{"id":"task_x"}`；返回 `{ ok, error }`。
#[no_mangle]
pub extern "C" fn lunac_tasks_cancel(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tasks_cancel", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(task_queue::cancel_json(&root, &read_arg(json)))
    })
}

/// 宿主 MCP 桥：阻塞跑完 stdin 上的 JSON-RPC 会话（`lunac.exe --mcp-server` 专用）。
///
/// **必须在 Flutter 初始化之前调用**：agent 把本进程当 stdio MCP 服务器拉起，
/// stdout 只能有协议行。返回 0 = 正常结束。
#[no_mangle]
pub extern "C" fn lunac_mcp_serve() -> i32 {
    ffi_i32_guard("lunac_mcp_serve", || {
        // CMD-056：MCP 桥读 `config/ai.json` 与工具目录，迁移必须先跑完。
        ensure_data_root();
        mcp_bridge::serve_stdio()
    })
}
