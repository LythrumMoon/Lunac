//! C ABI 导出（01_agent_chat）。

use super::*;

/// 返回 agent 状态（NUL 结尾的 UTF-8 静态串）。
///
/// 调用方只读，**不得 free**：指针指向静态内存，生命周期 = 进程。
/// M2 起真实运行态请用 `lunac_agent_running`（本函数只保留给启动日志的探针）。
#[no_mangle]
pub extern "C" fn lunac_agent_status() -> *const c_char {
    ffi_const_str_guard("lunac_agent_status", || {
        static STATUS: &[u8] = b"agent: ready (see lunac_agent_running)\0";
        STATUS.as_ptr().cast()
    })
}

/// 当前 C ABI 版本（Dart 侧据此判断库与代码是否配套）。
#[no_mangle]
pub extern "C" fn lunac_abi_version() -> u32 {
    ffi_u32_guard("lunac_abi_version", || ABI_VERSION)
}

/// 初始化宿主日志（幂等）：`<exe 根>\temp\logs\lunac-YYYY-MM-DD.log`。
///
/// 不调也会在第一次 `lunac_log_write` 时自动初始化；Dart 在 `main()` 里显式调一次，
/// 可以让「启动早期」的异常也落盘（见 `log.rs` 的开关与级别）。
#[no_mangle]
pub extern "C" fn lunac_log_init() {
    ffi_void_guard("lunac_log_init", || {
        // CMD-056：日志目录本身也在六桶布局里（`cache/logs`），先把迁移跑完再 init ——
        // 否则首启的第一批日志会落在旧 `temp/logs`。
        ensure_data_root();
        log::init("lunac");
        // 闪退日志与正常日志分开：panic hook + Windows 未处理异常（minidump）。
        crash::install_hooks();
        crash::write_start_marker("host start");
    })
}

/// 写一条宿主日志。`level`：1=error 2=warn 3=info 4=debug（其余按 info）。
///
/// `msg` 为 NUL 结尾的 UTF-8；**不返回**字符串，调用方无需 free。
// 导出的 FFI 入口：裸指针由 Dart 侧传入，这里已按 `is_null()` 判过，且签名不能改。
#[allow(clippy::not_unsafe_ptr_arg_deref)]
#[no_mangle]
pub extern "C" fn lunac_log_write(level: u32, msg: *const c_char) {
    ffi_void_guard("lunac_log_write", || {
        if msg.is_null() {
            return;
        }
        let text = unsafe { CStr::from_ptr(msg) }.to_string_lossy().to_string();
        let level = match level {
            1 => log::Level::Error,
            2 => log::Level::Warn,
            4 => log::Level::Debug,
            _ => log::Level::Info,
        };
        log::log(level, text);
    })
}

/// 写一条**闪退日志**（Dart 未捕获异常用）。返回文件路径，调用方负责
/// `lunac_free_string`；空串 = 写不进去。
///
/// 与 `lunac_log_write` 分开的原因：崩溃现场要单独成文件、长期保留，
/// 不与按日期滚动的正常日志混在一起（见 `crash.rs`）。
#[no_mangle]
pub extern "C" fn lunac_crash_log(kind: *const c_char, detail: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_crash_log", || {
        let kind = if kind.is_null() {
            "dart".to_string()
        } else {
            read_arg(kind)
        };
        let detail = if detail.is_null() {
            String::new()
        } else {
            read_arg(detail)
        };
        let kind = {
            let trimmed = kind.trim();
            if trimmed.is_empty() { "dart" } else { trimmed }
        };
        to_c_string(crash::write(kind, &detail))
    })
}

/// 正常退出：清掉「session.marker」，下次启动就不会误报 `unclean-exit`；
/// 同时把所有终端会话干净关掉（子进程不留在后台）。
#[no_mangle]
pub extern "C" fn lunac_log_shutdown() {
    ffi_void_guard("lunac_log_shutdown", || {
        // CMD-076 Item 1：桌宠 / 控制台开着时先快速收尾（0ms 隐藏 + 最多等 400ms），
        // 否则 WebView2 的窗口线程会把 `ExitProcess` 拖住。
        pet::shutdown();
        crash::clear_start_marker();
        terminal::shutdown();
    });
}

/// 通用「文本是否命中查询」：英文包含 / 英文子序列 + 拼音全拼 / 首字母 / 模糊。
///
/// 给 Dart 侧的本地列表筛选复用（音乐曲库等），口径与启动器一致：
///   · 英文：`set` 命中 Settings，`stg` 也命中（子序列）；
///   · 中文：`yy` / `yinyue` / `yyue` 命中「音乐」。
/// 空查询 = 全部命中（1）。返回 1 命中 / 0 不命中。
#[no_mangle]
pub extern "C" fn lunac_text_match(text: *const c_char, query: *const c_char) -> i32 {
    ffi_i32_guard("lunac_text_match", || {
        let text = read_arg(text).to_lowercase();
        let query = read_arg(query).trim().to_lowercase();
        if query.is_empty() {
            return 1;
        }
        if text.contains(&query) {
            return 1;
        }
        if is_fuzzy_query(&query) && subsequence_match(&text, &query) {
            return 1;
        }
        if pinyin_match(&text, &query) {
            return 1;
        }
        0
    })
}

/// 启动常驻 agent（M2；幂等）。返回空串 = 已启动 / 已在运行；否则是可读的失败原因。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_agent_start() -> *mut c_char {
    ffi_str_guard("lunac_agent_start", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("无法定位可执行文件目录".to_string());
        };
        match agent::start(&root) {
            Ok(()) => to_c_string(String::new()),
            Err(reason) => to_c_string(reason),
        }
    })
}

/// 停掉 agent（退出应用时调用；UI 关闭对话面板不调）。
#[no_mangle]
pub extern "C" fn lunac_agent_stop() {
    ffi_void_guard("lunac_agent_stop", agent::stop);
}

/// agent 是否在运行（1 = 是）。
#[no_mangle]
pub extern "C" fn lunac_agent_running() -> i32 {
    ffi_i32_guard("lunac_agent_running", || {
        if agent::running() {
            1
        } else {
            0
        }
    })
}

// ── VSCode 扩展的本机 HTTP / SSE 桥（v1 `agent_server.rs`，2026-11-15 移植）────────
//
// 三个端点与 v1 逐条一致（`/health` / `/agent/start` / `/agent/message` / `/agent/stream`），
// 共用**同一个** agent 进程。桥本身只有在 `start` 成功后才占端口；失败原因是给人看的。

/// 起桥（幂等）。返回 JSON：`ok` / `addr` / `running` / `error`。
#[no_mangle]
pub extern "C" fn lunac_vscode_bridge_start() -> *mut c_char {
    ffi_str_guard("lunac_vscode_bridge_start", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                json!({ "ok": false, "addr": vscode_bridge::BRIDGE_ADDR, "running": false,
                        "error": "无法定位可执行文件目录" })
                .to_string(),
            );
        };
        let payload = match vscode_bridge::start(root) {
            Ok(()) => json!({ "ok": true, "addr": vscode_bridge::BRIDGE_ADDR,
                              "running": vscode_bridge::running(), "error": "" }),
            Err(reason) => json!({ "ok": false, "addr": vscode_bridge::BRIDGE_ADDR,
                                   "running": vscode_bridge::running(), "error": reason }),
        };
        to_c_string(payload.to_string())
    })
}

/// 桥的诊断状态（不阻塞）。JSON：`running` / `addr` / `subscribers`。
#[no_mangle]
pub extern "C" fn lunac_vscode_bridge_status() -> *mut c_char {
    ffi_str_guard("lunac_vscode_bridge_status", || {
        to_c_string(
            json!({
                "running": vscode_bridge::running(),
                "addr": vscode_bridge::BRIDGE_ADDR,
                "subscribers": vscode_bridge::subscriber_count(),
                "evicted": vscode_bridge::evicted_count(),
            })
            .to_string(),
        )
    })
}

/// 停桥（幂等；只关监听与 SSE，不杀 agent）。
#[no_mangle]
pub extern "C" fn lunac_vscode_bridge_stop() {
    ffi_void_guard("lunac_vscode_bridge_stop", vscode_bridge::stop);
}

/// 计划留档（§待办 3-28.3）：`<exe 根>/ModuleData/plans/plan-<时间>.json`。
///
/// 返回 JSON：`{"ok":true,"path":"…"}` 或 `{"ok":false,"error":"…"}`。
/// 三份文本都由 Dart 侧给（原始计划 / 改后计划 / 备注）；本函数只负责落盘与命名。
#[no_mangle]
pub extern "C" fn lunac_plan_archive(
    original: *const c_char,
    edited: *const c_char,
    note: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_plan_archive", || {
        let Some(root) = exe_dir() else {
            return to_c_string(json!({ "ok": false, "error": "拿不到程序目录" }).to_string());
        };
        match plan_archive::archive(&root, &read_arg(original), &read_arg(edited), &read_arg(note)) {
            Ok(path) => to_c_string(
                json!({ "ok": true, "path": path.to_string_lossy() }).to_string(),
            ),
            Err(error) => to_c_string(json!({ "ok": false, "error": error }).to_string()),
        }
    })
}

/// 往 agent 的 stdin 写一行 JSON（Rust 补换行并 flush）。
///
/// 返回 0 = 已写入，1 = agent 未启动，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_agent_send(line: *const c_char) -> i32 {
    ffi_i32_guard("lunac_agent_send", || {
        match agent::send(&read_arg(line)) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-agent] send: {reason}");
                if reason.contains("未启动") {
                    1
                } else {
                    2
                }
            }
        }
    })
}

/// 取一条待处理的 stream-json 事件（没有则空串）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_agent_poll() -> *mut c_char {
    ffi_str_guard("lunac_agent_poll", || {
        to_c_string(agent::poll().unwrap_or_default())
    })
}

// ── 多槽位 agent（CMD-046：`main` / `pet` / `side`）──────────────────────────
//
// 每个槽位是一条独立的 agent.exe 进程 + 独立事件队列，槽之间没有共享状态，
// 所以桌宠聊天与侧对话可以跟主对话**同时**跑，不会互相偷事件。
// 槽位名只认 main / pet / side，其余一律归一成 main（乱码不该让 agent 起不来）。

/// 启动某个槽位的常驻 agent（幂等）。返回空串 = 已启动 / 已在运行，否则是可读原因。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_agent_slot_start(slot: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_agent_slot_start", || {
        ensure_data_root();
        let name = read_arg(slot);
        let Some(root) = exe_dir() else {
            return to_c_string("无法定位可执行文件目录".to_string());
        };
        match agent::start_slot(&root, &name) {
            Ok(()) => to_c_string(String::new()),
            Err(reason) => to_c_string(reason),
        }
    })
}

/// 停掉某个槽位的 agent（幂等；没启动也算成功）。
#[no_mangle]
pub extern "C" fn lunac_agent_slot_stop(slot: *const c_char) {
    ffi_void_guard("lunac_agent_slot_stop", || {
        agent::stop_slot(&read_arg(slot));
    })
}

/// 停掉**所有**槽位的 agent（应用退出时调用）。
#[no_mangle]
pub extern "C" fn lunac_agent_stop_all() {
    ffi_void_guard("lunac_agent_stop_all", agent::stop_all_slots);
}

/// 某个槽位是否在运行（1 = 是）。
#[no_mangle]
pub extern "C" fn lunac_agent_slot_running(slot: *const c_char) -> i32 {
    ffi_i32_guard("lunac_agent_slot_running", || {
        if agent::running_slot(&read_arg(slot)) {
            1
        } else {
            0
        }
    })
}

/// 往某个槽位的 stdin 写一行 JSON。0 = 已写入，1 = 未启动，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_agent_slot_send(slot: *const c_char, line: *const c_char) -> i32 {
    ffi_i32_guard("lunac_agent_slot_send", || {
        match agent::send_slot(&read_arg(slot), &read_arg(line)) {
            Ok(()) => 0,
            Err(reason) => {
                // 只进日志：`forbidden.md` §59（原始错误不上界面）。
                crate::log::warn(format!("agent slot send: {reason}"));
                if reason.contains("未启动") {
                    1
                } else {
                    2
                }
            }
        }
    })
}

/// 取走某个槽位的一条待处理事件（没有则空串）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_agent_slot_poll(slot: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_agent_slot_poll", || {
        to_c_string(agent::poll_slot(&read_arg(slot)).unwrap_or_default())
    })
}

/// 读 AI 配置（设置面板「AI 模型」用）：返回 JSON 对象字符串，没有配置时为 `{}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_ai_config() -> *mut c_char {
    ffi_str_guard("lunac_ai_config", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("{}".to_string());
        };
        to_c_string(
            serde_json::to_string(&agent::config_value(&root)).unwrap_or_else(|_| "{}".to_string()),
        )
    })
}

/// 保存 AI 配置（与现有文件合并，不覆盖未编辑的键）。
///
/// 返回 0 = 已保存，1 = JSON 非法，2 = 写失败。
/// 保存后需要重启 agent 才生效（对话面板的「新对话」会重新拉起）。
#[no_mangle]
pub extern "C" fn lunac_set_ai_config(json: *const c_char) -> i32 {
    ffi_i32_guard("lunac_set_ai_config", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return 1;
        };
        if value.as_object().is_none() {
            return 1;
        }
        match agent::save_config(&root, &value) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-agent] 保存 AI 配置失败: {reason}");
                2
            }
        }
    })
}

/// 预热应用 / 文件索引（幂等；Rust 侧起后台线程扫描，本函数立即返回）。
#[no_mangle]
pub extern "C" fn lunac_index_init() {
    ffi_void_guard("lunac_index_init", ensure_indexer);
}

// ── 对话「更多设置」（v1 localStorage 的 v2 对应物）────────────────────

/// 读对话设置快照：`thinking` / `runMode` / `profile` / `toolBlacklist` /
/// `toolCandidates` / `persona` / `personaMaxChars` / `workspace`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_chat_settings() -> *mut c_char {
    ffi_str_guard("lunac_chat_settings", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("{}".to_string());
        };
        to_c_string(chat_settings::snapshot_json(&root))
    })
}

/// 合并写入对话设置（只覆盖传入的键），返回 `{"ok":bool,"error":"…"}`。
///
/// 保存后需要重启 agent 才生效（与 v1 `set_security_profile` / `set_thinking_mode` 一致）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_chat_set_settings(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_chat_set_settings", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "无法定位可执行文件目录" }).to_string(),
            );
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "设置格式非法" }).to_string(),
            );
        };
        match chat_settings::save_patch(&root, &value) {
            Ok(_) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => {
                to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string())
            }
        }
    })
}

/// 保存人格（空文本 = 恢复内置人格）。返回 `{"ok":bool,"error":"…"}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_set_persona(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_set_persona", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "无法定位可执行文件目录" }).to_string(),
            );
        };
        match chat_settings::save_persona(&root, &read_arg(text)) {
            Ok(()) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 读多预设人格库（`config/personas.json`）。首次读取会播种 3 条起始预设并迁移
/// 旧的 `persona.md` / `pet-persona.md`。返回 `{activeAiId,activePetId,personas:[...]}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_personas_get() -> *mut c_char {
    ffi_str_guard("lunac_personas_get", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("{}".to_string());
        };
        to_c_string(chat_settings::personas_json(&root))
    })
}

/// 保存人格库（整体替换 `personas` 或就地切换 `activeAiId` / `activePetId`）。
/// 返回保存后的 JSON；非法输入返回 `{"ok":false,"error":"…"}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_personas_save(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_personas_save", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "无法定位可执行文件目录" }).to_string(),
            );
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "人格库格式非法" }).to_string(),
            );
        };
        match chat_settings::save_personas(&root, &value) {
            Ok(saved) => to_c_string(saved),
            Err(reason) => {
                to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string())
            }
        }
    })
}

/// 激活一条人格：`{"scope":"ai"|"pet","id":"…"}`（也接受 `activeAiId` / `activePetId`）。
/// 返回保存后的 JSON；作用域不符 / 未知 id 返回 `{"ok":false,"error":"…"}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_personas_activate(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_personas_activate", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "无法定位可执行文件目录" }).to_string(),
            );
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "激活参数格式非法" }).to_string(),
            );
        };
        match chat_settings::activate_persona(&root, &value) {
            Ok(saved) => to_c_string(saved),
            Err(reason) => {
                to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string())
            }
        }
    })
}

/// 读对话历史（JSON 数组字符串；没有历史时为 `[]`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_chat_history() -> *mut c_char {
    ffi_str_guard("lunac_chat_history", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("[]".to_string());
        };
        to_c_string(chat_history::load_json(&root))
    })
}

/// 写入 / 覆盖一条会话（按 `id`）。
///
/// 返回 0 = 已保存，1 = JSON 非法 / 缺 id，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_chat_history_save(session: *const c_char) -> i32 {
    ffi_i32_guard("lunac_chat_history_save", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(session)) else {
            return 1;
        };
        match chat_history::upsert(&root, &value) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-history] 保存失败: {reason}");
                if reason.contains("id") || reason.contains("对象") {
                    1
                } else {
                    2
                }
            }
        }
    })
}

/// 删除一条会话；不存在也算成功。
///
/// 返回 0 = 已处理，1 = id 为空，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_chat_history_delete(id: *const c_char) -> i32 {
    ffi_i32_guard("lunac_chat_history_delete", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        let id = read_arg(id);
        if id.trim().is_empty() {
            return 1;
        }
        match chat_history::delete(&root, id.trim()) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-history] 删除失败: {reason}");
                2
            }
        }
    })
}

/// 历史列表元数据（JSON 数组：id / title / createdAt / updatedAt / messageCount）。
///
/// 只读，不含 `messages` / `steps`；点开某条历史时再走 `lunac_chat_history_session`。
#[no_mangle]
pub extern "C" fn lunac_chat_history_meta() -> *mut c_char {
    ffi_str_guard("lunac_chat_history_meta", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("[]".to_string());
        };
        to_c_string(chat_history::list_meta_json(&root))
    })
}
