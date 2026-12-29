//! C ABI 导出（02_chat_mcp）。

use super::*;

/// 按 id 取完整会话（JSON；不存在 = `null`）。
#[no_mangle]
pub extern "C" fn lunac_chat_history_session(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_chat_history_session", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("null".to_string());
        };
        to_c_string(chat_history::session_json(&root, read_arg(id).trim()))
    })
}

/// 检索库体量快照（JSON：`{ok, entries, sessions, tasks, dbBytes, error}`）。
///
/// 只读；设置页 / 日志用它判断索引是否膨胀、是否需要重建。
#[no_mangle]
pub extern "C" fn lunac_library_stats() -> *mut c_char {
    ffi_str_guard("lunac_library_stats", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(serde_json::json!({ "ok": false, "error": "无法定位数据目录" }).to_string());
        };
        match library::stats(&root) {
            Ok(stats) => {
                let mut value = stats.to_json();
                value["ok"] = serde_json::json!(true);
                to_c_string(value.to_string())
            }
            Err(reason) => {
                to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string())
            }
        }
    })
}

/// 认知库体量快照（JSON：`{ok,nodes,edges,proposals,pendingProposals,error}`）。
///
/// 只读；慢循环与设置页用它判断统一认知库是否需要维护。
#[no_mangle]
pub extern "C" fn lunac_mind_stats() -> *mut c_char {
    ffi_str_guard("lunac_mind_stats", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(serde_json::json!({ "ok": false, "error": "无法定位数据目录" }).to_string());
        };
        to_c_string(mind_graph::stats_json(&root))
    })
}

/// 单次多跳认知检索：入参 JSON `{text,scope,project,allowedTools,limit}`。
///
/// 返回 `{ok,primary_nodes,linked_nodes,elapsed_ms,error}`；四条边界不变量
/// （边白名单 / Scope Firewall / 权限单调 / LTC 衰减）都在 `mind_graph` 里执行。
#[no_mangle]
pub extern "C" fn lunac_mind_query(req_json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_mind_query", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(serde_json::json!({ "ok": false, "error": "无法定位数据目录" }).to_string());
        };
        let query = match mind_graph::MindQuery::from_json(&read_arg(req_json)) {
            Ok(query) => query,
            Err(reason) => {
                return to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string())
            }
        };
        match mind_graph::retrieve(&root, &query) {
            Ok(recall) => {
                let mut value = recall.to_json();
                value["ok"] = serde_json::json!(true);
                value["error"] = serde_json::json!("");
                to_c_string(value.to_string())
            }
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 待审提案列表：`status` 为空 / `all` 返回全部，否则按 `pending|approved|rejected` 过滤。
#[no_mangle]
pub extern "C" fn lunac_mind_proposals_list(status: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_mind_proposals_list", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(serde_json::json!({ "ok": false, "error": "无法定位数据目录" }).to_string());
        };
        to_c_string(mind_graph::list_proposals_json(&root, &read_arg(status)))
    })
}

/// Human Sovereignty Gate：审批一条提案（`approve != 0` 原子晋升，否则拒绝）。
#[no_mangle]
pub extern "C" fn lunac_mind_proposal_review(id: *const c_char, approve: i32) -> *mut c_char {
    ffi_str_guard("lunac_mind_proposal_review", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(serde_json::json!({ "ok": false, "error": "无法定位数据目录" }).to_string());
        };
        to_c_string(mind_graph::review_proposal_json(&root, &read_arg(id), approve != 0))
    })
}

/// 向量覆盖率快照（JSON：`{total_nodes,embedded_nodes,model,dim,backend}`）。
///
/// 只读；用于慢循环自检与设置页判断混合检索是否真的生效。
#[no_mangle]
pub extern "C" fn lunac_mind_embed_stats() -> *mut c_char {
    ffi_str_guard("lunac_mind_embed_stats", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                json!({
                    "total_nodes": 0,
                    "embedded_nodes": 0,
                    "model": mind_embed::active_model(),
                    "dim": mind_embed::active_dim(),
                    "backend": mind_embed::backend_name(),
                })
                .to_string(),
            );
        };
        match mind_graph::embedding_stats_json(&root) {
            Ok(value) => to_c_string(value.to_string()),
            Err(reason) => to_c_string(
                json!({
                    "total_nodes": 0,
                    "embedded_nodes": 0,
                    "model": mind_embed::active_model(),
                    "dim": mind_embed::active_dim(),
                    "backend": mind_embed::backend_name(),
                    "error": reason,
                })
                .to_string(),
            ),
        }
    })
}

/// 回填 / 刷新 `mind_embeddings`：`{ok,reindexed,error}`。
///
/// 只补缺失或模型过期的节点，已有同模型向量不重复编码。
#[no_mangle]
pub extern "C" fn lunac_mind_reindex_embeddings() -> *mut c_char {
    ffi_str_guard("lunac_mind_reindex_embeddings", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                json!({ "ok": false, "reindexed": 0, "error": "无法定位数据目录" }).to_string(),
            );
        };
        match mind_graph::reindex_embeddings(&root) {
            Ok(count) => to_c_string(json!({ "ok": true, "reindexed": count, "error": "" }).to_string()),
            Err(reason) => {
                to_c_string(json!({ "ok": false, "reindexed": 0, "error": reason }).to_string())
            }
        }
    })
}

/// 列出 `extensions/market/` 与 `extensions/local/` 下所有合法的 `capability-pack.json`。
///
/// 返回 `{ok,packs,error}`；每个包带完整清单字段 + `bucket` / `target_dir`。
#[no_mangle]
pub extern "C" fn lunac_packs_list() -> *mut c_char {
    ffi_str_guard("lunac_packs_list", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(json!({ "ok": false, "packs": [], "error": "无法定位数据目录" }).to_string());
        };
        to_c_string(capability_pack::list_packs_json(&root))
    })
}

/// 从本地目录原子安装一个能力包：入参是包目录（内含 `capability-pack.json`）。
///
/// 返回 `{ok,id,name,version,source,scope,target_dir,nodes_mounted,edges_mounted,error}`。
#[no_mangle]
pub extern "C" fn lunac_pack_install_local(dir_path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pack_install_local", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(json!({ "ok": false, "error": "无法定位数据目录" }).to_string());
        };
        let source = read_arg(dir_path);
        let source = source.trim();
        if source.is_empty() {
            return to_c_string(json!({ "ok": false, "error": "能力包目录不能为空" }).to_string());
        }
        match capability_pack::install_pack_from_dir(&root, std::path::Path::new(source)) {
            Ok(receipt) => {
                let mut value = receipt.to_json();
                value["ok"] = json!(true);
                value["error"] = json!("");
                to_c_string(value.to_string())
            }
            Err(reason) => {
                to_c_string(json!({ "ok": false, "error": reason }).to_string())
            }
        }
    })
}

/// 原子卸载一个能力包：摘掉 `pack:<id>:` 全部节点 / 边并删除安装目录。
///
/// 返回 `{ok,id,nodes_removed,edges_removed,dirs_removed,error}`。
#[no_mangle]
pub extern "C" fn lunac_pack_uninstall(pack_id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pack_uninstall", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(json!({ "ok": false, "error": "无法定位数据目录" }).to_string());
        };
        match capability_pack::uninstall_pack(&root, read_arg(pack_id).trim()) {
            Ok(receipt) => {
                let mut value = receipt.to_json();
                value["ok"] = json!(true);
                value["error"] = json!("");
                to_c_string(value.to_string())
            }
            Err(reason) => {
                to_c_string(json!({ "ok": false, "error": reason }).to_string())
            }
        }
    })
}

/// 多镜像竞速：入参 JSON 数组（或 `{"urls":[...]}`），3 秒/镜像有界并行 HEAD。
///
/// 返回 `{ok,results:[{url,latency_ms,ok}],error}`，最快的健康镜像排在最前。
#[no_mangle]
pub extern "C" fn lunac_pack_race_mirrors(urls_json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pack_race_mirrors", || {
        to_c_string(capability_pack::race_mirrors_json(&read_arg(urls_json)))
    })
}

/// 系统强调色与深 / 浅色偏好（JSON：`accent` / `dark` / `source`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_system_theme() -> *mut c_char {
    ffi_str_guard("lunac_system_theme", || {
        to_c_string(appearance::system_theme_json())
    })
}

/// 已安装的主题包（JSON 数组；`<exe 根>/themes` 不存在 = `[]`，本函数不创建目录）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_themes() -> *mut c_char {
    ffi_str_guard("lunac_themes", || {
        // CMD-056：主题目录由迁移搬到 `runtime/themes`，读之前必须先把迁移跑完。
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(appearance::themes_json(&root))
    })
}

/// 主题目录（**不存在则创建**；「打开主题目录」入口用）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_themes_dir() -> *mut c_char {
    ffi_str_guard("lunac_themes_dir", || {
        // CMD-056：同上，先迁移再回报（本函数会**创建**目录，更要在正确的桶里建）。
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(appearance::themes_dir(&root))
    })
}

/// 当前主题 id（`config/appearance.json` 的 `themeId`；缺文件 = `default`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_appearance_theme() -> *mut c_char {
    ffi_str_guard("lunac_appearance_theme", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(appearance::theme_id(&root))
    })
}

/// 写主题 id（未知 id 收回到 `default`），返回 `{"ok":bool,"themeId":"…","error":"…"}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_set_appearance_theme(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_set_appearance_theme", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match appearance::set_theme_id(&root, &read_arg(id)) {
            Ok(actual) => to_c_string(
                serde_json::json!({ "ok": true, "themeId": actual, "error": "" }).to_string(),
            ),
            Err(reason) => to_c_string(
                serde_json::json!({ "ok": false, "themeId": "", "error": reason }).to_string(),
            ),
        }
    })
}

/// 外观配置快照（`config/appearance.json` 的合并结果，JSON 对象）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_appearance_config() -> *mut c_char {
    ffi_str_guard("lunac_appearance_config", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(appearance::config_json(&root))
    })
}

/// 合并写入外观配置（只覆盖传入的键），返回 `{"ok":bool,"error":"…"}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_set_appearance_config(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_set_appearance_config", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "配置格式非法" }).to_string(),
            );
        };
        match appearance::save_config_patch(&root, &value) {
            Ok(_) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 弹出系统文件对话框选背景图，返回选中的绝对路径（取消 / 失败 = 空串）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_appearance_pick_bg() -> *mut c_char {
    ffi_str_guard("lunac_appearance_pick_bg", || {
        to_c_string(appearance::pick_bg_image())
    })
}

/// 开机自启状态（JSON：`enabled` / `mechanism` / `stale` / `dev` / `supported`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_auto_start_info() -> *mut c_char {
    ffi_str_guard("lunac_auto_start_info", || {
        to_c_string(auto_start::info_json())
    })
}

/// 开启 / 关闭开机自启（`enabled` 非 0 = 开启）。
///
/// 返回空串 = 已生效；否则是**一句人话原因**（开发构建 / 权限不足 / 用户取消等），
/// 调用方据此把开关弹回原状态并显示原因。
#[no_mangle]
pub extern "C" fn lunac_auto_start_set(enabled: i32) -> *mut c_char {
    ffi_str_guard("lunac_auto_start_set", || {
        match auto_start::set_enabled(enabled != 0) {
            Ok(()) => to_c_string(String::new()),
            Err(reason) => {
                eprintln!("[lunac-autostart] 失败: {reason}");
                to_c_string(reason)
            }
        }
    })
}

/// 提权子进程入口（Dart `main()` 在建窗之前调用，随后以返回值作为退出码）。
#[no_mangle]
pub extern "C" fn lunac_auto_start_elevated(action: *const c_char) -> i32 {
    ffi_i32_guard("lunac_auto_start_elevated", || {
        auto_start::handle_elevated(&read_arg(action))
    })
}

/// 读剪贴板历史（JSON 数组；字段与 v1 相同：`clip_type` / `text` / `file_paths` / `time`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_clipboard_history() -> *mut c_char {
    ffi_str_guard("lunac_clipboard_history", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("[]".to_string());
        };
        to_c_string(clipboard_history::load_json(&root))
    })
}

/// 记一条剪贴板历史（去重 → 置顶 → 最多 30 条；空串 / 超长静默忽略）。
///
/// 返回 0 = 已处理，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_clipboard_history_append(text: *const c_char) -> i32 {
    ffi_i32_guard("lunac_clipboard_history_append", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        match clipboard_history::append(&root, &read_arg(text)) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-clip] 记录失败: {reason}");
                2
            }
        }
    })
}

/// 把一条已存在的记录提到最前（面板点击复制后调用）。
///
/// 返回 0 = 已处理，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_clipboard_history_promote(text: *const c_char) -> i32 {
    ffi_i32_guard("lunac_clipboard_history_promote", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        match clipboard_history::promote(&root, &read_arg(text)) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-clip] 置顶失败: {reason}");
                2
            }
        }
    })
}

/// 清空剪贴板历史（调用方负责二次确认）。
///
/// 返回 0 = 已清空，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_clipboard_history_clear() -> i32 {
    ffi_i32_guard("lunac_clipboard_history_clear", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        match clipboard_history::clear(&root) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-clip] 清空失败: {reason}");
                2
            }
        }
    })
}

/// 读全部备忘录（JSON 数组；字段同 v1：`id` / `text` / `tag` / `images` / `ts`）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_memo_list() -> *mut c_char {
    ffi_str_guard("lunac_memo_list", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string("[]".to_string());
        };
        to_c_string(memo::load_json(&root))
    })
}

/// 整体保存备忘录（清空全部 / 批量写入）。
///
/// 返回 0 = 已保存，1 = JSON 不是数组，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_memo_save(entries: *const c_char) -> i32 {
    ffi_i32_guard("lunac_memo_save", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(entries)) else {
            return 1;
        };
        match memo::save_json(&root, &value) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-memo] 保存失败: {reason}");
                if reason.contains("数组") {
                    1
                } else {
                    2
                }
            }
        }
    })
}

/// 新增 / 覆盖一条备忘录（按 `id`；新条目插到最前）。
///
/// 返回 0 = 已保存，1 = 缺 id / text，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_memo_upsert(entry: *const c_char) -> i32 {
    ffi_i32_guard("lunac_memo_upsert", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(entry)) else {
            return 1;
        };
        match memo::upsert(&root, &value) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-memo] 写入失败: {reason}");
                if reason.contains("缺") {
                    1
                } else {
                    2
                }
            }
        }
    })
}

/// 删除一条备忘录；不存在也算成功。返回 0 = 已处理，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_memo_delete(id: *const c_char) -> i32 {
    ffi_i32_guard("lunac_memo_delete", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        match memo::delete(&root, &read_arg(id)) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-memo] 删除失败: {reason}");
                2
            }
        }
    })
}

/// 清空全部备忘录（调用方负责二次确认）。返回 0 = 已清空，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_memo_clear() -> i32 {
    ffi_i32_guard("lunac_memo_clear", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        match memo::clear(&root) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-memo] 清空失败: {reason}");
                2
            }
        }
    })
}

/// 把剪贴板里的图片存进某条备忘录的图片目录（返回它的绝对路径）。
///
/// 入参 = 备忘录 id；返回 JSON：`{ "ok": bool, "path": "…", "error": "…" }`。
/// 图片统一落成 24 位 BMP（避免 32 位 DIB 的 alpha 让 Flutter 当成全透明）。
/// 面板负责再把 `path` 追加进该条目的 `images` 后写盘。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_memo_add_clipboard_image(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_memo_add_clipboard_image", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                json!({ "ok": false, "path": "", "error": "找不到数据根目录" }).to_string(),
            );
        };
        match memo::save_clipboard_image(&root, &read_arg(id)) {
            Ok(path) => to_c_string(json!({ "ok": true, "path": path, "error": "" }).to_string()),
            Err(reason) => {
                eprintln!("[lunac-memo] 粘贴图片失败: {reason}");
                to_c_string(json!({ "ok": false, "path": "", "error": reason }).to_string())
            }
        }
    })
}

/// 读全部自定义工具定义（`<exe 根>/tools/*.json`，v1 `list_tool_files` 的同口径）。
///
/// 返回 JSON：`{ "entries": [...], "error": "…" }`；坏 JSON / 缺字段只把那一份标成
/// `valid: false`，目录读不了时 `entries` 为空并给出原因，**不 panic**。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_mcp_config() -> *mut c_char {
    ffi_str_guard("lunac_mcp_config", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(mcp_config::load_json(&root))
    })
}

/// 写入一条工具定义 / 删除一条（v1 `save_tool_file` / `delete_tool_file` 的等价物）。
///
/// 入参 JSON：`{ "action": "save", "filename"?, "content" }` 或
/// `{ "action": "delete", "filename" }`。返回 JSON：`{ "ok": bool, "error": "…" }`。
/// 写盘用临时文件 + rename；文件名只允许 `tools` 目录下的裸 `.json`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_mcp_config_save(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_mcp_config_save", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let result = match serde_json::from_str::<serde_json::Value>(&read_arg(request)) {
            Ok(value) => mcp_config::save_json(&root, &value),
            Err(e) => Err(format!("请求不是合法 JSON：{e}")),
        };
        match result {
            Ok(()) => to_c_string(json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => {
                eprintln!("[lunac-tools] 保存失败: {reason}");
                to_c_string(json!({ "ok": false, "error": reason }).to_string())
            }
        }
    })
}
