//! C ABI 导出（06_chat_add）。

use super::*;

/// 「添加到对话」入队（预览窗 → 聊天面板 / 主窗，跨 FlutterEngine 用）。
///
/// 入参 `{"paths":["C:\\…"]}`；去重（大小写不敏感），上限 32 条（超出丢最早的）。
#[no_mangle]
pub extern "C" fn lunac_chat_attach_push(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_chat_attach_push", || {
        to_c_string(sandbox::chat_attach_push(&read_arg(json)))
    })
}

/// 取走全部待加入对话的文件（排空）：返回 `{"paths":[…]}`。
#[no_mangle]
pub extern "C" fn lunac_chat_attach_take() -> *mut c_char {
    ffi_str_guard("lunac_chat_attach_take", || {
        to_c_string(sandbox::chat_attach_take())
    })
}

/// 预览区终端：起一个会话（同号会话已存在时先干净替换）。
///
/// 入参 `{"id":"default","cwd":"…","cols":120,"rows":30}`（`id` 缺省 `default`）。
/// cwd 缺省是预览根（与 agent 同一个工作目录）；最多同时 8 个会话。
/// 返回 `{"ok":bool,"id":"…","pid":…,"cwd":"…","mode":"…","error":"…"}`。
#[no_mangle]
pub extern "C" fn lunac_term_start(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_term_start", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(terminal::start_json(&read_arg(json), &root))
    })
}

/// 预览区终端：写入按键 / 粘贴的字符（`{"id":"default","data":"…"}`）。
#[no_mangle]
pub extern "C" fn lunac_term_write(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_term_write", || {
        to_c_string(terminal::write_json(&read_arg(json)))
    })
}

/// 预览区终端：改尺寸（`{"id":"default","cols":120,"rows":30}`）。
#[no_mangle]
pub extern "C" fn lunac_term_resize(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_term_resize", || {
        to_c_string(terminal::resize_json(&read_arg(json)))
    })
}

/// 预览区终端：取走待显示的输出（排空）。返回 `{"ok":true,"data":"…","alive":bool}`。
#[no_mangle]
pub extern "C" fn lunac_term_read() -> *mut c_char {
    ffi_str_guard("lunac_term_read", || {
        to_c_string(terminal::read_json())
    })
}

/// 预览区终端：关掉默认终端（关标签 / 重新开始时调）。
#[no_mangle]
pub extern "C" fn lunac_term_stop() -> *mut c_char {
    ffi_str_guard("lunac_term_stop", || {
        to_c_string(terminal::stop_json())
    })
}

/// 预览区终端：取某个会话待显示的输出（入参是会话号；排空）。
///
/// 返回 `{"ok":bool,"id":"…","data":"…","alive":bool,"mode":"…","error":"…"}`。
#[no_mangle]
pub extern "C" fn lunac_term_read_session(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_term_read_session", || {
        to_c_string(terminal::read_session_json(&read_arg(id)))
    })
}

/// 预览区终端：关掉某个会话（入参是会话号）。
#[no_mangle]
pub extern "C" fn lunac_term_stop_session(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_term_stop_session", || {
        to_c_string(terminal::stop_session_json(&read_arg(id)))
    })
}

/// 预览区终端：列出全部会话 `{ok,sessions:[{id,pid,cwd,alive,mode}]}`。
#[no_mangle]
pub extern "C" fn lunac_term_list() -> *mut c_char {
    ffi_str_guard("lunac_term_list", || {
        to_c_string(terminal::list_sessions_json())
    })
}

/// 预览窗标签请求入队（AI 工具 → 聊天面板 → 预览窗，跨 FlutterEngine 用）。
///
/// 入参 `{"title":"…","kind":"app|file|url|workspace","target":"…"}`；
/// 返回 `{"ok":bool,"error":"…"}`，由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_preview_push(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_preview_push", || {
        to_c_string(sandbox::preview_push(&read_arg(json)))
    })
}

/// 取走全部待开的预览标签（排空）。返回 `{"tabs":[…]}`。
#[no_mangle]
pub extern "C" fn lunac_preview_take() -> *mut c_char {
    ffi_str_guard("lunac_preview_take", || {
        to_c_string(sandbox::preview_take())
    })
}

/// 列出后台 ComputerUse 会话（CMD-041，2026-12-30）：返回
/// `{"ok":bool,"sessions":[…]}`，按 `updatedAtMs` 倒序。
///
/// 只读 `<temp>/lunac-cu/*/latest.json`，从不碰浏览器的进程或连接。
#[no_mangle]
pub extern "C" fn lunac_cu_list() -> *mut c_char {
    ffi_str_guard("lunac_cu_list", || to_c_string(computer_use::list_json()))
}

/// 取某个后台会话的当前帧清单：`{"ok":bool,"sessionId":…,"framePath":…,…}`。
///
/// `session_id` 必须 `[a-zA-Z0-9_-]{1,32}`；`framePath` 会复核是否落在那条会话目录内。
#[no_mangle]
pub extern "C" fn lunac_cu_frame(session_id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_cu_frame", || {
        to_c_string(computer_use::frame_json(&read_arg(session_id)))
    })
}

/// 人在预览画布上的一次控制：`{"action":"pause|resume|takeover|release|close"}` 或
/// `{"action":"click|type|key|scroll",…}`。返回 `{"ok":bool,…}`。
///
/// 状态类直接写 `control.json`（agent 每轮轮询即生效）；输入类追加到
/// `control_queue.jsonl`，由 agent 的会话工作线程执行 —— 宿主没有 CDP 连接。
#[no_mangle]
pub extern "C" fn lunac_cu_control(session_id: *const c_char, json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_cu_control", || {
        to_c_string(computer_use::control_json(
            &read_arg(session_id),
            &read_arg(json),
        ))
    })
}

/// 播一次系统提示音（与 v1 `notify_sound` 同一个 MessageBox「星号」音）。
///
/// 为什么走 `MessageBeep` 而不是自带 wav / just_audio：
///   · 不新增资源与解码链路；
///   · 用户把系统提示音关掉时这里自然静音（不绕过系统意愿）；
///   · 静音 / 无音频设备时返回 0 都属正常，调用方不该据此报错。
#[no_mangle]
pub extern "C" fn lunac_notify_sound() -> i32 {
    ffi_i32_guard("lunac_notify_sound", || {
        #[cfg(windows)]
        {
            #[link(name = "user32")]
            extern "system" {
                fn MessageBeep(u_type: u32) -> i32;
            }
            // MB_ICONASTERISK = 0x0000_0040（与 v1 commands.rs 同一个音）
            unsafe { MessageBeep(0x0000_0040) }
        }
        #[cfg(not(windows))]
        {
            0
        }
    })
}

// ── 会话内「AI 改过的文件」审阅（2026-11-14）────────────────────
// 快照落在 `<exe 根>/temp/change-review/<session>/`（未传会话 = 根目录）；
// 每个会话一份，回退不会误还原别的会话改过的文件。细节见 change_review.rs。

/// 采一份「改动前」快照（**不带回合号**，等同第 0 回合；保留给旧调用方）。
#[no_mangle]
pub extern "C" fn lunac_change_snapshot(
    session: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_change_snapshot", || {
        to_c_string(change_review::snapshot(&read_arg(session), &read_arg(path), 0))
    })
}

/// 按回合采快照：入参 `{"session":"…","path":"C:\\…","turn":N}`（同一回合同一文件只采一次）。
#[no_mangle]
pub extern "C" fn lunac_change_snapshot_at(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_change_snapshot_at", || {
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let session = value
            .get("session")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let path = value
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let turn = value.get("turn").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        to_c_string(change_review::snapshot(session, path, turn))
    })
}

/// 快照 vs 当前磁盘内容的逐行差异。返回 `{ok, existed, added, removed, lines, …}`。
#[no_mangle]
pub extern "C" fn lunac_change_diff(
    session: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_change_diff", || {
        to_c_string(change_review::diff(&read_arg(session), &read_arg(path)))
    })
}

/// 确认保留改动（删快照，不动文件）。路径为空 = 全部确认（会话为空时 = 所有会话）。
#[no_mangle]
pub extern "C" fn lunac_change_accept(
    session: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_change_accept", || {
        to_c_string(change_review::accept(&read_arg(session), &read_arg(path)))
    })
}

/// 撤销改动（写回原文 / 删除 AI 新建的文件）。路径为空 = 全部撤销。
#[no_mangle]
pub extern "C" fn lunac_change_revert(
    session: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_change_revert", || {
        to_c_string(change_review::revert(&read_arg(session), &read_arg(path)))
    })
}

/// 回退到第 N 回合：只还原 `turn >= N` 的快照（v1 回退按钮的文件还原）。
/// 返回 `{ok, restored, deleted, failed, paths}`；`paths` 供前端从「改动文件」列表摘掉。
#[no_mangle]
pub extern "C" fn lunac_change_revert_since(session: *const c_char, turn: i32) -> *mut c_char {
    ffi_str_guard("lunac_change_revert_since", || {
        to_c_string(change_review::revert_since(
            &read_arg(session),
            turn.max(0) as u32,
        ))
    })
}

/// 这个文件是否还有未确认的改动快照。返回 `{pending}`。
#[no_mangle]
pub extern "C" fn lunac_change_pending(
    session: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_change_pending", || {
        to_c_string(change_review::pending(&read_arg(session), &read_arg(path)))
    })
}

/// 清掉已删会话的快照目录（v1 `prune_frames`）：入参是**保留的会话 id 数组**。
#[no_mangle]
pub extern "C" fn lunac_change_prune(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_change_prune", || {
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let keep: Vec<String> = value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(|text| text.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        to_c_string(change_review::prune(&keep))
    })
}

/// 追加一条用量日志（入参 `{"date":"YYYY-MM-DD","record":{…}}`，与 v1 同格式）。
///
/// 返回 `{"ok":bool,"error":"…"}`，由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_usage_append(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_usage_append", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "参数不是合法 JSON" }).to_string(),
            );
        };
        let date = value
            .get("date")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let Some(record) = value.get("record") else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "缺少用量记录" }).to_string(),
            );
        };
        match usage::append(&root, date, record) {
            Ok(()) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 读多天用量并汇总（入参 `{"dates":[…],"utcOffsetMinutes":480}`）。
///
/// 返回 JSON 数组（天 → 模型 → 小时），由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_usage_range(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_usage_range", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value = serde_json::from_str::<serde_json::Value>(&read_arg(json))
            .unwrap_or_else(|_| serde_json::json!({}));
        let dates: Vec<String> = value
            .get("dates")
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let offset = value
            .get("utcOffsetMinutes")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            .clamp(-24 * 60, 24 * 60) as i32;
        to_c_string(serde_json::to_string(&usage::read_range(&root, &dates, offset)).unwrap_or_default())
    })
}

/// 定价表状态：`{path,text,pendingPath,pendingText}`（读不出就是空串）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_pricing_state() -> *mut c_char {
    ffi_str_guard("lunac_pricing_state", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(usage::pricing_state_json(&root))
    })
}

/// 确保 `config/pricing.json` 存在（缺文件时落预置骨架），返回 `{ok,path,error}`。
#[no_mangle]
pub extern "C" fn lunac_pricing_ensure() -> *mut c_char {
    ffi_str_guard("lunac_pricing_ensure", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match usage::ensure_pricing_file(&root) {
            Ok(path) => to_c_string(
                serde_json::json!({ "ok": true, "path": path.display().to_string(), "error": "" })
                    .to_string(),
            ),
            Err(reason) => to_c_string(
                serde_json::json!({ "ok": false, "path": "", "error": reason }).to_string(),
            ),
        }
    })
}

/// 确认候选价格（`today` = 本地 `YYYY-MM-DD`；先校验后覆盖），返回 `{ok,path,error}`。
#[no_mangle]
pub extern "C" fn lunac_pricing_commit(today: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pricing_commit", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match usage::commit_pricing_pending(&root, &read_arg(today)) {
            Ok(path) => to_c_string(
                serde_json::json!({ "ok": true, "path": path.display().to_string(), "error": "" })
                    .to_string(),
            ),
            Err(reason) => to_c_string(
                serde_json::json!({ "ok": false, "path": "", "error": reason }).to_string(),
            ),
        }
    })
}

/// 放弃候选价格（删掉候选文件）。
#[no_mangle]
pub extern "C" fn lunac_pricing_discard() -> *mut c_char {
    ffi_str_guard("lunac_pricing_discard", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match usage::clear_pricing_pending(&root) {
            Ok(()) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 静默更新定价表（CMD-126）：无聊天窗、零工具，只写 `config/pricing.json`。
///
/// 返回 `{"ok":bool,"updated":N,"error":"…"}`；失败也是一份干净的 JSON。
#[no_mangle]
pub extern "C" fn lunac_pricing_silent_update() -> *mut c_char {
    ffi_str_guard("lunac_pricing_silent_update", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(usage::silent_update_pricing_json(&root))
    })
}

/// 追加一条边界判定（白箱账本 W0）。入参 `{"date":"YYYY-MM-DD","entry":{…}}`。
///
/// `ts` / `v` 由宿主生成，前端传入的一律忽略；返回 `{"ok":bool,"error":"…"}`。
/// 失败由前端静默忽略 —— 账本是旁路，不能因为写盘失败打断对话。
#[no_mangle]
pub extern "C" fn lunac_security_ledger_append(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_security_ledger_append", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "参数不是合法 JSON" }).to_string(),
            );
        };
        let date = value
            .get("date")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let Some(entry) = value.get("entry") else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "缺少边界判定" }).to_string(),
            );
        };
        match security_ledger::append(&root, date, entry) {
            Ok(_) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 读最近的边界判定（新 → 旧）。入参 `{"limit":200}`，返回 JSON 数组。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_security_ledger_recent(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_security_ledger_recent", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value = serde_json::from_str::<serde_json::Value>(&read_arg(json))
            .unwrap_or_else(|_| serde_json::json!({}));
        let limit = value
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(200)
            .clamp(1, 10_000) as usize;
        to_c_string(
            serde_json::to_string(&security_ledger::recent(&root, limit)).unwrap_or_default(),
        )
    })
}

/// 导出自包含的复盘包（账本 + policy + 版本 / OS build，不含 Key / Cookie）。
///
/// 入参 `{"policy":{…},"appVersion":"0.9.45"}`，返回 `{ok,path,error}`。
#[no_mangle]
pub extern "C" fn lunac_security_ledger_export(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_security_ledger_export", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value = serde_json::from_str::<serde_json::Value>(&read_arg(json))
            .unwrap_or_else(|_| serde_json::json!({}));
        let policy = value
            .get("policy")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let app_version = value
            .get("appVersion")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        match security_ledger::export(&root, &policy, app_version) {
            Ok(path) => to_c_string(
                serde_json::json!({ "ok": true, "path": path.display().to_string(), "error": "" })
                    .to_string(),
            ),
            Err(reason) => to_c_string(
                serde_json::json!({ "ok": false, "path": "", "error": reason }).to_string(),
            ),
        }
    })
}

/// 判定预演：把一条命令交给 `agent.exe --analyze`（只分析、不执行），
/// 返回 `{ok,analysis,error}`；`analysis` 与审批请求里的同形（危险 / 不可判定 / 可证只读）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_security_analyze(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_security_analyze", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match security_ledger::analyze_command(&root, &read_arg(text)) {
            Ok(analysis) => to_c_string(
                serde_json::json!({ "ok": true, "analysis": analysis, "error": "" }).to_string(),
            ),
            Err(reason) => to_c_string(
                serde_json::json!({ "ok": false, "analysis": null, "error": reason }).to_string(),
            ),
        }
    })
}

/// 会话「轨迹」预览（§待办 3-28.12）：把一条会话（`chat_history` 的形状）拍平成
/// NDJSON 事件行，**不落盘**。入参就是会话对象本身。
///
/// 返回 `{ok,id,lines,count,bytes,truncated,error}`；每行都过了 `mask_secrets()`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_session_trace(session: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_session_trace", || {
        match serde_json::from_str::<serde_json::Value>(&read_arg(session)) {
            Ok(value) => to_c_string(session_export::trace_json(&value)),
            Err(error) => to_c_string(
                json!({
                    "ok": false,
                    "id": "",
                    "lines": [],
                    "count": 0,
                    "bytes": 0,
                    "truncated": false,
                    "error": format!("会话不是合法 JSON：{error}"),
                })
                .to_string(),
            ),
        }
    })
}

/// 导出当前会话为 `.jsonl`（`<exe 根>\ModuleData\exports\session-<id>-<UTC>.jsonl`）。
///
/// 入参同 `lunac_session_trace`；返回 `{ok,path,count,bytes,truncated,error}`。
/// **不发任何请求**：只是把已有会话写成文件（过 `mask_secrets()`，不含凭据）。
#[no_mangle]
pub extern "C" fn lunac_session_export(session: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_session_export", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match serde_json::from_str::<serde_json::Value>(&read_arg(session)) {
            Ok(value) => to_c_string(session_export::export_json(&root, &value)),
            Err(error) => to_c_string(
                json!({
                    "ok": false,
                    "path": "",
                    "count": 0,
                    "bytes": 0,
                    "truncated": false,
                    "error": format!("会话不是合法 JSON：{error}"),
                })
                .to_string(),
            ),
        }
    })
}

/// 读全部自定义启动项（JSON 数组；每项 `name` / `path` / `source`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_custom_apps() -> *mut c_char {
    ffi_str_guard("lunac_custom_apps", || {
        ensure_data_root();
        let items: Vec<serde_json::Value> = lunac_indexer::app_indexer::list_custom_apps()
            .into_iter()
            .map(|app| {
                json!({
                    "name": app.name,
                    "path": app.path,
                    "source": app.source,
                })
            })
            .collect();
        to_c_string(serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string()))
    })
}

/// 新增一条自定义启动项（入参 JSON：`{"name": "...", "path": "..."}`）。
///
/// 返回 0 = 已注册，1 = 参数非法，2 = 注册失败（文件不存在 / 已注册 / 写失败）。
#[no_mangle]
pub extern "C" fn lunac_add_custom_app(entry: *const c_char) -> i32 {
    ffi_i32_guard("lunac_add_custom_app", || {
        ensure_data_root();
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(entry)) else {
            return 1;
        };
        let Some(object) = value.as_object() else {
            return 1;
        };
        let Some(name) = object.get("name").and_then(|v| v.as_str()) else {
            return 1;
        };
        let Some(path) = object.get("path").and_then(|v| v.as_str()) else {
            return 1;
        };
        if path.trim().is_empty() {
            return 1;
        }
        match lunac_indexer::app_indexer::add_custom_app(name, path) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-quicklaunch] 注册失败: {reason}");
                2
            }
        }
    })
}
