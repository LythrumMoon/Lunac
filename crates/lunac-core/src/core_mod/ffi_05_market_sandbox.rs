//! C ABI 导出（05_market_sandbox）。

use super::*;

/// 启用 / 停用插件（`enabled != 0` = 启用）。返回 JSON：`ok` / `id` / `enabled` / `error`。
///
/// 停用会立刻收掉该插件的 sidecar、构建与插件窗口（「已停用」不该还有进程在跑）。
/// 状态落在 `<exe 根>/config/plugins/state.json`。
#[no_mangle]
pub extern "C" fn lunac_market_set_enabled(id: *const c_char, enabled: i32) -> *mut c_char {
    ffi_str_guard("lunac_market_set_enabled", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = plugin_market::plugins_dir(&root);
        let id_text = read_arg(id);
        let payload = match plugin_market::set_enabled(&id_text, enabled != 0, &dir) {
            Ok(state) => json!({
                "ok": true,
                "id": id_text,
                "enabled": state,
                "error": "",
            }),
            Err(reason) => json!({
                "ok": false,
                "id": id_text,
                "enabled": false,
                "error": reason,
            }),
        };
        to_c_string(payload.to_string())
    })
}

/// 从本地目录安装插件（目录里必须直接有 `lunac-plugin.json`）。
/// 返回 JSON：`ok` / `id` / `error`（与 `lunac_market_install` 同形）。
#[no_mangle]
pub extern "C" fn lunac_market_install_local(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_market_install_local", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = plugin_market::plugins_dir(&root);
        let payload = match plugin_market::install_local(&read_arg(path), &dir) {
            Ok(id) => json!({ "ok": true, "id": id, "error": "" }),
            Err(reason) => json!({ "ok": false, "id": "", "error": reason }),
        };
        to_c_string(payload.to_string())
    })
}

/// 读市场注册表配置（`indexUrl` / `mirrorPrefixes` / `builtinPrefixes` / `jsdelivrFallback`）。
#[no_mangle]
pub extern "C" fn lunac_market_registry_get() -> *mut c_char {
    ffi_str_guard("lunac_market_registry_get", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_market::registry_config_json(&root))
    })
}

/// 写市场注册表配置。返回 JSON：`ok` / `config` / `error`。
#[no_mangle]
pub extern "C" fn lunac_market_registry_set(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_market_registry_set", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let payload = match plugin_market::set_registry_config(&root, &read_arg(json)) {
            Ok(cfg) => json!({ "ok": true, "config": cfg, "error": "" }),
            Err(reason) => json!({ "ok": false, "config": serde_json::Value::Null, "error": reason }),
        };
        to_c_string(payload.to_string())
    })
}

/// 吊销插件的 sidecar 信任（只发指令，不自动执行代码）。
///
/// 会一并收掉在跑的 sidecar ——「已撤销」不该还有进程活着。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_revoke(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_revoke", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let id_text = read_arg(id);
        let payload = match plugin_runtime::revoke_trust(&root, &id_text) {
            Ok(removed) => {
                let stopped = plugin_runtime::stop(id_text.trim());
                json!({
                    "ok": true,
                    "id": id_text,
                    "removed": removed,
                    "stopped": stopped,
                    "error": "",
                })
            }
            Err(reason) => json!({
                "ok": false,
                "id": id_text,
                "removed": 0,
                "stopped": false,
                "error": reason,
            }),
        };
        to_c_string(payload.to_string())
    })
}

/// 打开插件窗口（按清单的 `ui.mode`）。返回 JSON：`ok` / `id` / `mode` / `url` / `port` / `error`。
#[no_mangle]
pub extern "C" fn lunac_plugin_host_open(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_host_open", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_host::open(&root, &read_arg(id)))
    })
}

/// 关掉插件窗口。返回 JSON：`ok` / `id` / `closed`。
#[no_mangle]
pub extern "C" fn lunac_plugin_host_close(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_host_close", || {
        let id_text = read_arg(id);
        let closed = plugin_host::close(&id_text);
        to_c_string(json!({ "ok": true, "id": id_text, "closed": closed }).to_string())
    })
}

/// 关掉全部插件窗口（退出应用前调）。#[no_mangle]
pub extern "C" fn lunac_plugin_host_close_all() {
    ffi_void_guard("lunac_plugin_host_close_all", || {
        plugin_host::close_all();
    });
}

/// 当前开着的插件窗口（`{ ok, windows: [{ id, mode, port, hasBridge }] }`）。
#[no_mangle]
pub extern "C" fn lunac_plugin_host_list() -> *mut c_char {
    ffi_str_guard("lunac_plugin_host_list", || {
        to_c_string(plugin_host::list_open())
    })
}

/// 当前这次安装的进度快照（`InstallState`，字段与 v1 同名同义）。///
/// 不阻塞（只读一个内存里的快照）。Dart 侧在安装期间 500ms 轮询一次 ——
/// v2 没有 v1 的插件事件总线，轮询是同一份语义的实现方式。
#[no_mangle]
pub extern "C" fn lunac_market_install_state() -> *mut c_char {
    ffi_str_guard("lunac_market_install_state", || {
        to_c_string(
            json!({
                "state": plugin_market::install_state(),
                "busy": plugin_market::install_busy(),
            })
            .to_string(),
        )
    })
}

/// 磁盘上还剩哪些可续传的断点（`temp/downloads/*.part`）。
///
/// 不阻塞（只扫一个目录）。重启后界面靠它把「继续下载 (37%)」挂回对应的行。
#[no_mangle]
pub extern "C" fn lunac_market_pending_downloads() -> *mut c_char {
    ffi_str_guard("lunac_market_pending_downloads", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = plugin_market::plugins_dir(&root);
        to_c_string(
            json!({ "entries": plugin_market::pending_downloads(&dir) }).to_string(),
        )
    })
}

/// 暂停 / 继续当前这次下载。`paused != 0` = 暂停。幂等（没有活动下载时只置标志）。
#[no_mangle]
pub extern "C" fn lunac_market_install_pause(paused: i32) -> *mut c_char {
    ffi_str_guard("lunac_market_install_pause", || {
        plugin_market::set_install_paused(paused != 0);
        to_c_string(json!({ "ok": true, "paused": paused != 0 }).to_string())
    })
}

/// 取消当前这次依赖下载（删 `.part`，整次安装由调用方回滚）。幂等。
#[no_mangle]
pub extern "C" fn lunac_market_cancel_dependency() -> *mut c_char {
    ffi_str_guard("lunac_market_cancel_dependency", || {
        plugin_market::cancel_dependency_install();
        to_c_string(json!({ "ok": true }).to_string())
    })
}

/// 给已装插件补装清单里的依赖（走网络 → Dart 侧必须放进后台 isolate）。
///
/// 返回 JSON：`ok` / `id` / `installed`（装了几条）/ `error`。
#[no_mangle]
pub extern "C" fn lunac_market_install_deps(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_market_install_deps", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = plugin_market::plugins_dir(&root);
        let id_text = read_arg(id);
        let payload = match plugin_market::install_dependencies_for(&id_text, &dir) {
            Ok(count) => json!({ "ok": true, "id": id_text, "installed": count, "error": "" }),
            Err(reason) => json!({ "ok": false, "id": id_text, "installed": 0, "error": reason }),
        };
        to_c_string(payload.to_string())
    })
}

// ── 插件运行时（sidecar）：让 AI 写的插件可以用任何语言 / 框架 ──────────────
//
// 契约见 `plugin_runtime.rs` 模块头；与 v1 `plugin_sidecar.rs` 同口径。
// 所有函数返回 JSON（Rust 分配，调用方 `lunac_free_string`）；
// `start` / `request` / `http` 会阻塞（起进程 / 等回包），Dart 侧必须放进后台 isolate。

/// sidecar 状态：清单 / 信任 / 运行 / 退出原因 / 事件游标。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_status(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_status", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_runtime::status_json(&root, &read_arg(id)))
    })
}

/// 起 sidecar。`owner` = 面板 / 窗口标识（关窗时按它收进程）。
///
/// 未信任时返回 `status:"needs_trust"` + 信任卡内容（命令 / 参数 / 校验和 / 授权端口）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_start(
    id: *const c_char,
    owner: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_start", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_runtime::start_json(
            &root,
            &read_arg(owner),
            &read_arg(id),
        ))
    })
}

/// stdio 请求：`{"id":N,"method":…,"params":…}`，等回包（30s 超时）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_request(
    id: *const c_char,
    method: *const c_char,
    params_json: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_request", || {
        to_c_string(plugin_runtime::request_json(
            &read_arg(id),
            &read_arg(method),
            &read_arg(params_json),
        ))
    })
}

/// 宿主代请求 `127.0.0.1:<port>`（`port = 0` 用插件自己的端口）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_http(
    id: *const c_char,
    method: *const c_char,
    path: *const c_char,
    body: *const c_char,
    port: u16,
) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_http", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_runtime::http_json(
            &root,
            &read_arg(id),
            &read_arg(method),
            &read_arg(path),
            &read_arg(body),
            port,
        ))
    })
}

/// 停止某个插件的 sidecar。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_stop(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_stop", || {
        to_c_string(plugin_runtime::stop_json(&read_arg(id)))
    })
}

/// 按 owner 收掉它起的全部 sidecar（面板 / 窗口关闭时调）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_stop_owner(owner: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_stop_owner", || {
        to_c_string(plugin_runtime::stop_owner_json(&read_arg(owner)))
    })
}

/// 信任一次（`remember != 0` 落盘，否则仅本会话）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_trust(
    id: *const c_char,
    remember: u8,
) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_trust", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_runtime::trust_json(
            &root,
            &read_arg(id),
            remember != 0,
        ))
    })
}

/// 拒绝（本会话内不再询问）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_deny(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_deny", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_runtime::deny_json(&root, &read_arg(id)))
    })
}

/// 拉取 `since` 之后的事件（面板每秒轮询）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_events(
    id: *const c_char,
    since: u64,
) -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_events", || {
        to_c_string(plugin_runtime::events_json(&read_arg(id), since))
    })
}

/// 收掉全部 sidecar（应用退出前调）。
#[no_mangle]
pub extern "C" fn lunac_plugin_runtime_kill_all() -> *mut c_char {
    ffi_str_guard("lunac_plugin_runtime_kill_all", || {
        to_c_string(plugin_runtime::kill_all_json())
    })
}

/// 读一个插件存储键：入参 id + key，返回 `{ ok, key, found, value, error }`。
///
/// 存储路径 `<exe 根>/ModuleData/plugins/<id>/kv.json`（v1 `plugin_kv` 的等价物）。
#[no_mangle]
pub extern "C" fn lunac_plugin_kv_get(
    id: *const c_char,
    key: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_plugin_kv_get", || {
        // CMD-056：插件数据从 `ModuleData/` 搬到 `plugin-data/`，读之前先迁移完。
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_kv::get_json(&root, &read_arg(id), &read_arg(key)))
    })
}

/// 写一个插件存储键：入参 `{ "id": "…", "key": "…", "value": … }`。
///
/// 回执 `{ ok, key, bytes, error }`（`bytes` = 写完后的整份存储大小）。
/// 配额：单插件 256 KiB / 单值 64 KiB / 键数 256；超了拒绝且不动已有数据。
#[no_mangle]
pub extern "C" fn lunac_plugin_kv_set(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_kv_set", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match serde_json::from_str::<serde_json::Value>(&read_arg(request)) {
            Ok(value) => to_c_string(plugin_kv::set_json(&root, &value)),
            Err(error) => to_c_string(
                json!({ "ok": false, "key": "", "bytes": 0, "error": format!("请求不是合法 JSON：{error}") })
                    .to_string(),
            ),
        }
    })
}

/// 删一个插件存储键：入参 id + key，返回 `{ ok, key, removed, bytes, error }`。
#[no_mangle]
pub extern "C" fn lunac_plugin_kv_delete(
    id: *const c_char,
    key: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_plugin_kv_delete", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_kv::delete_json(&root, &read_arg(id), &read_arg(key)))
    })
}

/// 列出一个插件存储的全部键：`{ ok, entries:[{key,bytes}], bytes, error }`。
#[no_mangle]
pub extern "C" fn lunac_plugin_kv_list(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_kv_list", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_kv::list_json(&root, &read_arg(id)))
    })
}

/// 清空一个插件的存储（删掉整份 `kv.json`）：`{ ok, bytes, error }`。
#[no_mangle]
pub extern "C" fn lunac_plugin_kv_clear(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_kv_clear", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(plugin_kv::clear_json(&root, &read_arg(id)))
    })
}

/// 插件开发工具链状态（轨道 H）：入参 `{ "plugin": "…" }`。
///
/// 回执 `{ ok, plugin, name, fingerprint, profiles[], build, running, granted, error }`；
/// `profiles[]` 每项带 `name / install / binDir / granted / installed / dir`。
/// 回执里**没有任何授权判定以外的语义**：`granted` 只表示「账本里有当前指纹的记录」。
#[no_mangle]
pub extern "C" fn lunac_plugin_toolchain_status(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_toolchain_status", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        with_json(request, "plugin", |value| {
            plugin_toolchain::status_json(&root, value)
        })
    })
}

/// 授权一个工具链 profile：`{ "plugin": "…", "profile": "node" }`。
///
/// 只有用户点「授权」才会调到这里（AI 只能改清单声明，不能自批）。回执 `{ ok, error }`。
#[no_mangle]
pub extern "C" fn lunac_plugin_toolchain_grant(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_toolchain_grant", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        with_json(request, "plugin", |value| {
            plugin_toolchain::grant_json(&root, value)
        })
    })
}

/// 撤销授权并**立刻停掉**在跑的安装 / 构建：`{ "plugin": "…", "profile": "…"? }`。
///
/// `profile` 为空 = 撤销该插件全部。回执 `{ ok, removed, stopped, error }`。
#[no_mangle]
pub extern "C" fn lunac_plugin_toolchain_revoke(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_toolchain_revoke", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        with_json(request, "plugin", |value| {
            plugin_toolchain::revoke_json(&root, value)
        })
    })
}

/// 跑工具链的安装命令（需已授权）：`{ "plugin": "…", "profile": "…" }`。
///
/// 回执 `{ ok, bytes, steps:[{command,code,ok,timedOut,output}], error }`。
/// **同步执行**（npm 冷装较慢）：前端走 `Isolate.run`，别卡面板。
#[no_mangle]
pub extern "C" fn lunac_plugin_toolchain_install(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_toolchain_install", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        with_json(request, "plugin", |value| {
            plugin_toolchain::install_json(&root, value)
        })
    })
}

/// 跑插件的 `dev.build.command`（需已授权；**永不自动触发**）：`{ "plugin": "…" }`。
///
/// 回执 `{ ok, code, durationMs, timedOut, stopped, output, error }`。
#[no_mangle]
pub extern "C" fn lunac_plugin_toolchain_build(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_toolchain_build", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        with_json(request, "plugin", |value| {
            plugin_toolchain::build_json(&root, value)
        })
    })
}

/// 停止在跑的安装 / 构建（整棵进程树）：`{ "plugin": "…" }` → `{ ok, stopped, error }`。
#[no_mangle]
pub extern "C" fn lunac_plugin_toolchain_stop(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_plugin_toolchain_stop", || {
        with_json(request, "plugin", plugin_toolchain::stop_json)
    })
}

/// 预览窗当前根的状态（项目根只读 / 草稿区可写；用量与条目数）。
///
/// 根目录跟随 `chat_settings::resolve_workspace`：选了项目就是项目根，否则是沙箱草稿区。
/// **它不是 OS 级隔离**：边界来自 agent 的启动参数（cwd + `--add-dir`），
/// 本函数只读地统计（见 `docs/sandbox-research.md`）。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_sandbox_status() -> *mut c_char {
    ffi_str_guard("lunac_sandbox_status", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(sandbox::status_json(&root))
    })
}

/// 预览根清单（最多 8 层 / 2,000 条；目录在前）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_sandbox_list() -> *mut c_char {
    ffi_str_guard("lunac_sandbox_list", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(sandbox::list_json(&root))
    })
}

/// 单层懒加载目录清单（预览树逐级展开用）。
///
/// 入参是相对预览根的目录路径（空串 = 根）。只读当前这一层的直接子项，
/// 不递归、没有 2,000 条上限；`..` / 绝对路径 / 越界一律返回 `ok:false`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_sandbox_list_dir(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_sandbox_list_dir", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(sandbox::list_dir_json(&root, &read_arg(path)))
    })
}

/// 只读预览预览根里的一个文件（入参是相对路径；越界一律拒绝）。
///
/// 文本最多回 1 MiB（`truncated` 标明截断）；图片只回绝对路径交给界面渲染。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_sandbox_read(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_sandbox_read", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(sandbox::read_json(&root, &read_arg(path)))
    })
}

/// 清空沙箱草稿区（删全部子项、保留根目录；调用方负责二次确认）。
///
/// 项目根是只读的，会返回 `{ok:false,error}`，不会删项目文件。
/// 返回 JSON：`ok` / `removed` / `failed` / `error`。
#[no_mangle]
pub extern "C" fn lunac_sandbox_clear() -> *mut c_char {
    ffi_str_guard("lunac_sandbox_clear", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(sandbox::clear_json(&root))
    })
}

/// 预览区文件操作（「小 VSCode」）：新建文本文件。
///
/// 入参 `{"path":"相对沙箱根的路径","text":"内容"}`；同名已存在一律拒绝（不覆盖）。
/// 返回 `{"ok":bool,"path":"…","error":"…"}`，由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_sandbox_write(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_sandbox_write", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let path = value
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let text = value.get("text").and_then(|v| v.as_str()).unwrap_or_default();
        to_c_string(sandbox::write_json(&root, path, text))
    })
}

/// 预览区文件操作：新建目录（上级目录必须已存在；同名已存在就拒绝）。
#[no_mangle]
pub extern "C" fn lunac_sandbox_mkdir(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_sandbox_mkdir", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let path = value
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        to_c_string(sandbox::mkdir_json(&root, path))
    })
}

/// 预览区文件操作：重命名 / 移动（同一沙箱内；目标不存在）。
#[no_mangle]
pub extern "C" fn lunac_sandbox_rename(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_sandbox_rename", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let from = value
            .get("from")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let to = value.get("to").and_then(|v| v.as_str()).unwrap_or_default();
        to_c_string(sandbox::rename_json(&root, from, to))
    })
}

/// 预览区文件操作：删除文件 / 空目录（沙箱根不可删）。
#[no_mangle]
pub extern "C" fn lunac_sandbox_delete(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_sandbox_delete", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let value: serde_json::Value =
            serde_json::from_str(&read_arg(json)).unwrap_or(serde_json::Value::Null);
        let path = value
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        to_c_string(sandbox::delete_json(&root, path))
    })
}
