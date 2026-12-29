//! C ABI 导出（04_media_market）。

use super::*;

// ── 本地媒体库的 v1 形态（SQLite + 后台扫描线程，`media_lib.rs`）──
//
// 面板打开时只查库（不重新解析几千个文件的标签）；扫描是后台线程 + 进度轮询；
// 删曲目连索引与封面缓存一起删。库文件与表结构**与 v1 同一份**。

/// 曲库目录列表（含每个目录的曲目数与「目录还在不在」）：`{ok,error,roots[]}`。
#[no_mangle]
pub extern "C" fn lunac_media_roots() -> *mut c_char {
    ffi_str_guard("lunac_media_roots", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(media_lib::roots_json(&root))
    })
}

/// 添加曲库目录（**不立刻扫描**）：`{ok,error,roots[]}`。
#[no_mangle]
pub extern "C" fn lunac_media_add_root(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_media_add_root", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(media_lib::add_root_json(&root, &read_arg(path)))
    })
}

/// 移除曲库目录（连同它的曲目）；扫描进行中拒绝（`ERR_SCAN_RUNNING`）。
#[no_mangle]
pub extern "C" fn lunac_media_remove_root(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_media_remove_root", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(media_lib::remove_root_json(&root, &read_arg(path)))
    })
}

/// 开始扫描（后台线程，立刻返回）。入参空串 = 扫全部。
#[no_mangle]
pub extern "C" fn lunac_media_scan_start(root_path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_media_scan_start", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(media_lib::scan_start_json(&root, &read_arg(root_path)))
    })
}

/// 扫描进度（界面 500ms 轮询一次；不扫时拿到上一次的结果）。
#[no_mangle]
pub extern "C" fn lunac_media_scan_status() -> *mut c_char {
    ffi_str_guard("lunac_media_scan_status", || {
        to_c_string(media_lib::scan_status_json())
    })
}

/// 查曲目：`{ok,error,total,items[]}`（`total` 不受 `limit` 影响）。
#[no_mangle]
pub extern "C" fn lunac_media_tracks(
    root_path: *const c_char,
    query: *const c_char,
    limit: i32,
) -> *mut c_char {
    ffi_str_guard("lunac_media_tracks", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let limit = if limit <= 0 { 1000 } else { limit as u32 };
        to_c_string(media_lib::tracks_json(
            &root,
            &read_arg(root_path),
            &read_arg(query),
            limit,
        ))
    })
}

/// 从库里删除单个文件（磁盘文件 + 索引 + 封面缓存）：`{ok,error}`。
#[no_mangle]
pub extern "C" fn lunac_media_delete_file(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_media_delete_file", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(media_lib::delete_file_json(&root, &read_arg(path)))
    })
}

/// 弹「打开」选一份播放列表（`.m3u/.m3u8/.pls`）：`{ok,path}`（空串 = 取消）。
#[no_mangle]
pub extern "C" fn lunac_media_pick_playlist() -> *mut c_char {
    ffi_str_guard("lunac_media_pick_playlist", || {
        to_c_string(media_lib::pick_playlist_json())
    })
}

/// 读一份播放列表文件的曲目（**不入库**）：`{ok,error,name,total,items[]}`。
#[no_mangle]
pub extern "C" fn lunac_media_playlist(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_media_playlist", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(media_lib::playlist_json(&root, &read_arg(path)))
    })
}

// ── 调音（v1 `player.rs` 的控制面；DSP 内核直接用 `tuning-engine`）──────────
//
// 全部返回 `{ok, error, data}`；`data` 是同一份 `TuningDto`（含频响曲线）。
// `data` 里字段为 camelCase（`preampDb` / `bassDb` / `filter.freq_hz` 除外 ——
// 滤波器段与磁盘 / 引擎同形，保持 snake_case，避免三层各翻一次）。

/// 读调音状态（配置 + 用户预设 + 频响曲线）。
#[no_mangle]
pub extern "C" fn lunac_tuning_get() -> *mut c_char {
    ffi_str_guard("lunac_tuning_get", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::get_json(&root))
    })
}

/// 只改总开关（不重置链）。`enabled != 0` = 开。
#[no_mangle]
pub extern "C" fn lunac_tuning_set_enabled(enabled: i32) -> *mut c_char {
    ffi_str_guard("lunac_tuning_set_enabled", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::set_enabled_json(&root, enabled != 0))
    })
}

/// 整条链重置成某条预设，并设置开关（v1 `player_tuning_set`）。
#[no_mangle]
pub extern "C" fn lunac_tuning_set_preset(enabled: i32, preset: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_set_preset", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::set_preset_json(&root, enabled != 0, &read_arg(preset)))
    })
}

/// 把一条预设整条展开进来（开关不动）。
#[no_mangle]
pub extern "C" fn lunac_tuning_apply_preset(preset: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_apply_preset", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::apply_preset_json(&root, &read_arg(preset)))
    })
}

/// 覆盖整条链（入参 camelCase JSON，`preset` 变 `custom`；合法性由引擎校验）。
#[no_mangle]
pub extern "C" fn lunac_tuning_set_chain(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_set_chain", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::set_chain_json(&root, &read_arg(json)))
    })
}

/// 把当前链存成用户预设（`overwrite != 0` 才允许覆盖同名）。
#[no_mangle]
pub extern "C" fn lunac_tuning_preset_save(name: *const c_char, overwrite: i32) -> *mut c_char {
    ffi_str_guard("lunac_tuning_preset_save", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::preset_save_json(&root, &read_arg(name), overwrite != 0))
    })
}

#[no_mangle]
pub extern "C" fn lunac_tuning_preset_delete(name: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_preset_delete", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::preset_delete_json(&root, &read_arg(name)))
    })
}

#[no_mangle]
pub extern "C" fn lunac_tuning_preset_rename(from: *const c_char, to: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_preset_rename", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::preset_rename_json(&root, &read_arg(from), &read_arg(to)))
    })
}

/// 导入预设文件（**导入即应用**）。
#[no_mangle]
pub extern "C" fn lunac_tuning_preset_import(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_preset_import", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::preset_import_json(&root, &read_arg(path)))
    })
}

/// 导出当前链到预设文件。
#[no_mangle]
pub extern "C" fn lunac_tuning_preset_export(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_preset_export", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::preset_export_json(&root, &read_arg(path)))
    })
}

/// A / B 两槽各自有没有快照。
#[no_mangle]
pub extern "C" fn lunac_tuning_ab_state() -> *mut c_char {
    ffi_str_guard("lunac_tuning_ab_state", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::ab_state_json(&root))
    })
}

#[no_mangle]
pub extern "C" fn lunac_tuning_ab_save(slot: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_ab_save", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::ab_save_json(&root, &read_arg(slot)))
    })
}

#[no_mangle]
pub extern "C" fn lunac_tuning_ab_apply(slot: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tuning_ab_apply", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(tuning::ab_apply_json(&root, &read_arg(slot)))
    })
}

/// 弹「打开」选一个预设文件：`{ok,canceled,path,error}`（取消不是错误）。
#[no_mangle]
pub extern "C" fn lunac_tuning_preset_pick() -> *mut c_char {
    ffi_str_guard("lunac_tuning_preset_pick", || {
        to_c_string(tuning::pick_preset_json())
    })
}

/// 弹「另存为」选导出位置：`{ok,canceled,path,error}`。
#[no_mangle]
pub extern "C" fn lunac_tuning_preset_pick_save() -> *mut c_char {
    ffi_str_guard("lunac_tuning_preset_pick_save", || {
        to_c_string(tuning::pick_export_json())
    })
}

/// 弹「打开」选卷积脉冲响应（WAV）：`{ok,canceled,path,error}`。
#[no_mangle]
pub extern "C" fn lunac_tuning_pick_ir() -> *mut c_char {
    ffi_str_guard("lunac_tuning_pick_ir", || {
        to_c_string(tuning::pick_ir_json())
    })
}

/// **实时测量**一次「最终送到硬件的频响」（WASAPI 回环，约 6 秒，**会出声**）。
///
/// 结果 `data`：`{sampleRate,freqs,db,chainDb,refDb,coverage,elapsedMs}`
/// （`chainDb` = 仅自身链，**这条**才该跟合成曲线对齐）。
/// 这是阻塞调用（两趟各 ~2 秒）⇒ Dart 侧必须放 `Isolate.run`。
#[no_mangle]
pub extern "C" fn lunac_tuning_measure() -> *mut c_char {
    ffi_str_guard("lunac_tuning_measure", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match tuning_probe::measure(&root) {
            Ok(data) => to_c_string(
                serde_json::json!({ "ok": true, "error": "", "data": data }).to_string(),
            ),
            Err(error) => to_c_string(
                serde_json::json!({ "ok": false, "error": error, "data": null }).to_string(),
            ),
        }
    })
}

// ── 本地播放（v1 `player.rs` 的出声层；DSP 链挂在解码后、出声前）──
//
// 全部返回 `{ok, error, data}`，`data` 是同一份 `PlayerDto`
// （`active/playing/path/positionMs/durationMs/volume/video`）。
// 之前 v2 用 Dart 的 `just_audio` 出声 —— 那是**架构级缺口**：
// 调音链必须改样本流，样本在 Rust 侧才拿得到（见 player.rs 文件头）。

/// 播放一个本地文件（会先停掉上一首；调音链按当前配置自动挂上）。
///
/// `autoplay != 0` = 装好就开声；`0` = 装好但停在首帧（面板自己再 `resume`）。
#[no_mangle]
pub extern "C" fn lunac_player_play(path: *const c_char, autoplay: i32) -> *mut c_char {
    ffi_str_guard("lunac_player_play", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(player::play_json(&root, &read_arg(path), autoplay != 0))
    })
}

#[no_mangle]
pub extern "C" fn lunac_player_pause() -> *mut c_char {
    ffi_str_guard("lunac_player_pause", || {
        to_c_string(player::pause_json())
    })
}

#[no_mangle]
pub extern "C" fn lunac_player_resume() -> *mut c_char {
    ffi_str_guard("lunac_player_resume", || {
        to_c_string(player::resume_json())
    })
}

#[no_mangle]
pub extern "C" fn lunac_player_stop() -> *mut c_char {
    ffi_str_guard("lunac_player_stop", || {
        to_c_string(player::stop_json())
    })
}

/// 拖动进度（毫秒；越界由 `rodio` 饱和到 `[0, duration]`）。
///
/// seek 会顺带**复位调音链的滤波器状态**（否则旧样本的尾音会拖进新位置）。
#[no_mangle]
pub extern "C" fn lunac_player_seek(position_ms: u64) -> *mut c_char {
    ffi_str_guard("lunac_player_seek", || {
        to_c_string(player::seek_json(position_ms))
    })
}

/// 音量（0..1，越界夹紧并记住，下一首沿用）。
#[no_mangle]
pub extern "C" fn lunac_player_volume(value: f64) -> *mut c_char {
    ffi_str_guard("lunac_player_volume", || {
        to_c_string(player::volume_json(value as f32))
    })
}

/// 当前播放状态（面板轮询进度用；没有会话时也返回 `data`，只是 `active=false`）。
#[no_mangle]
pub extern "C" fn lunac_player_status() -> *mut c_char {
    ffi_str_guard("lunac_player_status", || {
        to_c_string(player::status_json())
    })
}

/// 代理状态：系统代理（是否开启 / 地址）/ 本地服务（未接入 / 端口）/ mihomo 内核
/// （是否可用 / 搜索路径）。JSON 对象字符串。
///
/// 本函数只**读**系统代理，不改任何设置。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_proxy_status() -> *mut c_char {
    ffi_str_guard("lunac_proxy_status", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(proxy::status_json(&root))
    })
}

/// 开关 Windows 系统代理：`enabled != 0` = 开启（`server` 只在开启时使用）。
///
/// 返回 JSON：`ok` / `error` / `system`（失败时 `system` 仍是实际状态）。
/// 首次开启会备份系统原值，关闭时还原；没有备份时关闭是**空操作**并给出原因。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
/// 启动时修复「系统代理还指着本机、引擎却已经没了」的残留（避免所有网站连不上）。
#[no_mangle]
pub extern "C" fn lunac_proxy_repair_stale() -> *mut c_char {
    ffi_str_guard("lunac_proxy_repair_stale", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(proxy::repair_stale_local(&root))
    })
}

/// TUN 状态：驱动是否安装、是否已提权、会话是否在跑、会话端口与出站接口。
///
/// 纯读：不加载 DLL、不改任何全局状态 —— 面板每次刷新都会调它。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_proxy_tun_status() -> *mut c_char {
    ffi_str_guard("lunac_proxy_tun_status", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(native_proxy::tun_status_json(&root))
    })
}

/// 开启 TUN 模式（需要管理员权限 + `wintun.dll` + 引擎已在跑）。
/// 返回 `{ok, error}`；失败原因直接可展示。
#[no_mangle]
pub extern "C" fn lunac_proxy_tun_start() -> *mut c_char {
    ffi_str_guard("lunac_proxy_tun_start", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(native_proxy::tun_start_json(&root))
    })
}

/// 关闭 TUN 模式（幂等；同时清掉残留的 /1 路由并把出站绑定归零）。
#[no_mangle]
pub extern "C" fn lunac_proxy_tun_stop() -> *mut c_char {
    ffi_str_guard("lunac_proxy_tun_stop", || {
        to_c_string(native_proxy::tun_stop_json())
    })
}

/// 安装 `wintun.dll`（下载官方包 → 校验 SHA-256 → 解包 → 原子写入）。
///
/// 这条会走网络，耗时可达数十秒，Dart 侧**必须**放在 isolate 里调（见 `isolate_jobs.dart`）。
#[no_mangle]
pub extern "C" fn lunac_proxy_tun_install_driver() -> *mut c_char {
    ffi_str_guard("lunac_proxy_tun_install_driver", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(native_proxy::tun_install_driver_json(&root))
    })
}

/// 以管理员身份重启本程序（UAC 弹窗）；用户点「否」时回 `{ok:false, error}` 而不是崩溃。
#[no_mangle]
pub extern "C" fn lunac_proxy_relaunch_elevated() -> *mut c_char {
    ffi_str_guard("lunac_proxy_relaunch_elevated", || {
        to_c_string(native_proxy::relaunch_elevated_json())
    })
}

/// 强制关闭系统代理（不依赖备份；引擎起不来时的兜底）。
#[no_mangle]
pub extern "C" fn lunac_proxy_force_disable() -> *mut c_char {
    ffi_str_guard("lunac_proxy_force_disable", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(proxy::force_disable_local(&root))
    })
}

/// 拉取订阅地址（http / https）并返回正文 JSON：`{ok, error, text}`。
///
/// 面板的「订阅链接」输入走这一条 FFI，而不是在 Dart 里自己发 HTTP：
/// 代理设置、UA、超时、重定向与回环绕行都与规则集拉取保持同一套口径。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_proxy_fetch_subscription(url: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_proxy_fetch_subscription", || {
        let url = read_arg(url);
        to_c_string(proxy::fetch_subscription_json(&url))
    })
}

#[no_mangle]
pub extern "C" fn lunac_proxy_system_set(enabled: i32, server: *const c_char) -> *mut c_char {    ffi_str_guard("lunac_proxy_system_set", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(proxy::set_system_json(&root, enabled != 0, &read_arg(server)))
    })
}

/// 启动自研代理引擎。入参 JSON：
/// `{"links":["ss://…","trojan://…"], "port":7890, "active":0, "mode":"rule",
///   "ruleMode":"blacklist", "ruleDomains":["baidu.com"], "rules":["MATCH,PROXY"]}`
/// （`links` 也可换成 `subscription` = 整段 base64 订阅）。
#[no_mangle]
pub extern "C" fn lunac_proxy_local_start(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_proxy_local_start", || {
        ensure_data_root();
        to_c_string(native_proxy::start_json(&read_arg(json)))
    })
}

/// 停止自研代理引擎。
#[no_mangle]
pub extern "C" fn lunac_proxy_local_stop() -> *mut c_char {
    ffi_str_guard("lunac_proxy_local_stop", || {
        ensure_data_root();
        to_c_string(native_proxy::stop_json())
    })
}

/// 自研代理引擎状态（运行 / 端口 / 节点 / 跳过原因）。
#[no_mangle]
pub extern "C" fn lunac_proxy_local_status() -> *mut c_char {
    ffi_str_guard("lunac_proxy_local_status", || {
        ensure_data_root();
        to_c_string(native_proxy::status_json())
    })
}

/// 切换节点（运行中即刻生效）。
#[no_mangle]
pub extern "C" fn lunac_proxy_local_select(index: u32) -> *mut c_char {
    ffi_str_guard("lunac_proxy_local_select", || {
        ensure_data_root();
        to_c_string(native_proxy::select_json(index as usize))
    })
}

/// 节点时延（重建期为 TCP 连通耗时；`scope:"tcp"` 如实标注）。
#[no_mangle]
pub extern "C" fn lunac_proxy_local_delay(index: u32) -> *mut c_char {
    ffi_str_guard("lunac_proxy_local_delay", || {
        ensure_data_root();
        to_c_string(native_proxy::delay_json(index as usize))
    })
}

/// 节点清单（面板展示用）。
#[no_mangle]
pub extern "C" fn lunac_proxy_nodes() -> *mut c_char {
    ffi_str_guard("lunac_proxy_nodes", || {
        ensure_data_root();
        to_c_string(native_proxy::proxies_json())
    })
}

/// 最近 `limit` 条请求日志（JSON 数组，按时间正序；面板每 2s 取 200 条）。
///
/// 每条：`{"host":"…","port":443,"route":"node|direct|rejected","detail":"订阅 · 香港 01"}`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_proxy_requests(limit: u32) -> *mut c_char {
    ffi_str_guard("lunac_proxy_requests", || {
        ensure_data_root();
        let limit = if limit == 0 { 200 } else { limit as usize };
        to_c_string(native_proxy::requests_json(limit))
    })
}

/// 切换模式（`rule` 规则模式 / `global` 全局代理）。运行中即刻生效。
#[no_mangle]
pub extern "C" fn lunac_proxy_local_mode(mode: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_proxy_local_mode", || {
        ensure_data_root();
        to_c_string(native_proxy::set_mode_json(&read_arg(mode)))
    })
}

/// 出口地区（经当前节点取 `ipinfo.io/country`；失败如实报错）。
/// JSON：`{"ok":true,"country":"JP","error":""}`。
#[no_mangle]
pub extern "C" fn lunac_proxy_exit_info() -> *mut c_char {
    ffi_str_guard("lunac_proxy_exit_info", || {
        ensure_data_root();
        to_c_string(native_proxy::exit_json())
    })
}

/// 自定义服务器字段 → 分享链接（面板的「服务器导入 → 自定义服务器」用）。
/// 入参 JSON：`{"kind":"ss|trojan|vless","name":…,"server":…,"port":…,
/// "password":…,"method":…,"uuid":…}`；返回 `{"ok","link","name","kind","error"}`。
#[no_mangle]
pub extern "C" fn lunac_proxy_custom_link(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_proxy_custom_link", || {
        ensure_data_root();
        to_c_string(native_proxy::build_custom_link_json(&read_arg(json)))
    })
}

/// 已装插件清单（扫 `<exe 根>/Modules`）。JSON：`entries[]` / `dir` / `error`。
///
/// 坏包也会列出来（`valid: false` + `error` 原样带回）—— 否则用户只会看到插件
/// 「莫名其妙消失」。返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_market_installed() -> *mut c_char {
    ffi_str_guard("lunac_market_installed", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = plugin_market::plugins_dir(&root);
        let entries = plugin_market::list_installed(&dir);
        to_c_string(
            json!({
                "entries": entries,
                "dir": dir.to_string_lossy(),
                "error": "",
            })
            .to_string(),
        )
    })
}

/// 远端插件索引（https，只读；按 `config/plugins/registry.json` 走镜像回退）。
///
/// JSON：`entries[]` / `error`。走网络，Dart 侧必须放进后台 isolate。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_market_index() -> *mut c_char {
    ffi_str_guard("lunac_market_index", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let payload = match plugin_market::fetch_index_with_config(&root) {
            Ok(entries) => json!({ "entries": entries, "error": "" }),
            Err(reason) => json!({ "entries": [], "error": reason }),
        };
        to_c_string(payload.to_string())
    })
}

/// 从 https zip 安装插件（同 id = 重装 / 升级，失败回滚）。
///
/// 入参：`url`（必须公网 https）、`sha256`（空 = 不校验）。返回 JSON：
/// `ok` / `id` / `error`。走网络 + 解压，Dart 侧必须放进后台 isolate。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_market_install(url: *const c_char, sha256: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_market_install", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = plugin_market::plugins_dir(&root);
        let payload = match plugin_market::install_from_url(
            &read_arg(url),
            &read_arg(sha256),
            &dir,
        ) {
            Ok(id) => json!({ "ok": true, "id": id, "error": "" }),
            Err(reason) => json!({ "ok": false, "id": "", "error": reason }),
        };
        to_c_string(payload.to_string())
    })
}

/// 卸载插件（递归删插件目录）。返回 JSON：`ok` / `id` / `error` / `revoked`。
///
/// 先收 sidecar / 构建 / 插件窗口，再吊销 sidecar 信任 ——「装过又删掉」不该留下可用授权。
#[no_mangle]
pub extern "C" fn lunac_market_uninstall(id: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_market_uninstall", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = plugin_market::plugins_dir(&root);
        let id_text = read_arg(id);
        let payload = match plugin_market::uninstall(&id_text, &dir) {
            Ok(()) => {
                // 信任吊销失败不该让「已经删掉了」变成失败：如实带回 revoked 字段。
                let revoked = match plugin_runtime::revoke_trust(&root, &id_text) {
                    Ok(n) => json!({ "ok": true, "removed": n, "error": "" }),
                    Err(reason) => json!({ "ok": false, "removed": 0, "error": reason }),
                };
                json!({ "ok": true, "id": id_text, "revoked": revoked, "error": "" })
            }
            Err(reason) => json!({ "ok": false, "id": id_text, "error": reason }),
        };
        to_c_string(payload.to_string())
    })
}
