//! C ABI 导出（03_mcp_music）。

use super::*;

/// 远端 MCP 组入口（§待办 3-31 ①）：返回 `<exe 根>/config/mcp.json` 的绝对路径，
/// 文件不存在就先落一份空模板 `{"servers": []}`（已存在则一个字节都不动）。
///
/// 返回 `{ ok, path, error }`；界面拿到路径后交给系统默认编辑器打开。
#[no_mangle]
pub extern "C" fn lunac_mcp_config_file() -> *mut c_char {
    ffi_str_guard("lunac_mcp_config_file", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match mcp_config::ensure_remote_file(&root) {
            Ok(path) => to_c_string(
                json!({ "ok": true, "path": path.to_string_lossy(), "error": "" }).to_string(),
            ),
            Err(reason) => {
                eprintln!("[lunac-tools] 准备 mcp.json 失败: {reason}");
                to_c_string(json!({ "ok": false, "path": "", "error": reason }).to_string())
            }
        }
    })
}

/// 列出 `<exe 根>/skills` 下的技能（v1「设置 · AI · 技能」组的读半边）。
///
/// 返回 JSON：`{ "entries": [...], "error": "…" }`；`entries[]` 字段
/// `key` / `name` / `description` / `fork` / `bytes` / `valid`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_skills() -> *mut c_char {
    ffi_str_guard("lunac_skills", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(skills_admin::list_json(&root))
    })
}

/// 读一份技能的 `SKILL.md` 原文：入参是 key，返回 `{ ok, key, content, error }`。
#[no_mangle]
pub extern "C" fn lunac_skills_read(key: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skills_read", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(skills_admin::read_json(&root, &read_arg(key)))
    })
}

/// 写入 / 覆盖一份技能：入参 `{ "key": "…", "content": "…" }`，返回 `{ ok, key, error }`。
///
/// `key` 只允许 `[A-Za-z0-9_-]`；写入走临时文件 + rename。
#[no_mangle]
pub extern "C" fn lunac_skills_save(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skills_save", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match serde_json::from_str::<serde_json::Value>(&read_arg(request)) {
            Ok(value) => to_c_string(skills_admin::save_json(&root, &value)),
            Err(error) => to_c_string(
                json!({ "ok": false, "key": "", "error": format!("请求不是合法 JSON：{error}") })
                    .to_string(),
            ),
        }
    })
}

/// 扫一份技能正文（安装前的安全闸，§待办 3-28.9）：入参是 `SKILL.md` 原文，
///
/// 返回 `{ risk: "safe"|"warn"|"danger", bytes, findings:[{code,severity,line,excerpt,why}] }`。
/// 判定只有这一处（安装流程与界面上的「检查」按钮共用）。
#[no_mangle]
pub extern "C" fn lunac_skill_scan(content: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skill_scan", || {
        to_c_string(skill_scan::scan_json(&read_arg(content)))
    })
}

/// 删除一份技能（整个 `skills/<key>` 目录）：入参是 key，返回 `{ ok, key, error }`。
#[no_mangle]
pub extern "C" fn lunac_skills_delete(key: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skills_delete", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(skills_admin::delete_json(&root, &read_arg(key)))
    })
}

/// 「精选」技能索引 + 与已装技能的比对（§待办 3-28.9 ①）。
///
/// 返回 `{ ok, version, updated, entries[], error }`；每条 `status` 是
/// `installed` / `outdated` / `missing`。清单来自随包分发的 `skills/curated.json`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_skills_curated() -> *mut c_char {
    ffi_str_guard("lunac_skills_curated", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(skills_admin::curated_json(&root))
    })
}

/// 从「精选」安装 / 修复一份技能：入参 `{ key, overwrite, acceptScan, acceptPermissions }`。
///
/// 与 URL 安装走**同一条**安装闸（哈希 / 危险扫描 / 权限 diff / 审计），只是来源换成
/// 随包只读镜像（不联网）。回执形状与 `lunac_skills_install` 完全一致。
#[no_mangle]
pub extern "C" fn lunac_skills_install_curated(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skills_install_curated", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match serde_json::from_str::<serde_json::Value>(&read_arg(request)) {
            Ok(value) => to_c_string(skills_admin::install_curated_json(&root, &value)),
            Err(error) => to_c_string(
                json!({ "ok": false, "key": "", "error": format!("请求不是合法 JSON：{error}") })
                    .to_string(),
            ),
        }
    })
}

/// 从 raw URL 安装一份技能：入参 `{ "key": "…", "url": "https://…", "overwrite": bool }`。
///
/// 返回 `{ ok, key, bytes, name, exists, scan, scanBlocked, error }`；`exists=true` 表示同名
/// 技能已存在、等用户确认覆盖后再带 `overwrite=true` 重发。只收 `https://`，下载时就地卡
/// 128 KiB。**安装前过安全扫描**（`skill_scan`）：命中 `danger` 时回 `scanBlocked=true`
/// 且不落盘，用户看过检查结果后带 `acceptScan=true` 重发才装。
#[no_mangle]
pub extern "C" fn lunac_skills_install(request: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skills_install", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match serde_json::from_str::<serde_json::Value>(&read_arg(request)) {
            Ok(value) => to_c_string(skills_admin::install_json(&root, &value)),
            Err(error) => to_c_string(
                json!({
                    "ok": false,
                    "key": "",
                    "bytes": 0,
                    "name": "",
                    "exists": false,
                    "error": format!("请求不是合法 JSON：{error}"),
                })
                .to_string(),
            ),
        }
    })
}

/// 读取一份工具定义的原始 JSON 文本（v1 `read_tool_file`）。
///
/// 返回 JSON：`{ "ok": bool, "content": "…", "error": "…" }`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_tool_read(filename: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_tool_read", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(mcp_config::read_file_json(&root, &read_arg(filename)))
    })
}

/// 翻译词典底座（缓存 → MyMemory + 有道）。
///
/// 返回 JSON 字符串：成功时字段与 v1 `TranslateResult` 一致
/// （`text` / `from` / `to` / `source` / `cached` / `translation` / `phonetic` /
/// `explains` / `examples[]`）；失败时是 `{"error": "…"}`（空输入 / 超长 / 网络组件不可用）。
/// 联网失败按 v1 口径降级为 `source: "none"`，**不会 panic**。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_translate_lookup(
    text: *const c_char,
    from: *const c_char,
    to: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_translate_lookup", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match translate::lookup(&root, &read_arg(text), &read_arg(from), &read_arg(to)) {
            Ok(result) => to_c_string(serde_json::to_string(&result).unwrap_or_else(|_| {
                r#"{"error":"译文序列化失败"}"#.to_string()
            })),
            Err(reason) => {
                eprintln!("[lunac-translate] 词典查询失败: {reason}");
                to_c_string(translate_error_json(&reason))
            }
        }
    })
}

/// 翻译模型补漏（**会花钱**，只在用户点按钮时调用；复用 `config/ai.json`）。
///
/// 返回形状与 [`lunac_translate_lookup`] 相同；失败时 `{"error": "…"}`，
/// 文案只说「哪一步没成 + 用户能做什么」。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_translate_ai(
    text: *const c_char,
    from: *const c_char,
    to: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_translate_ai", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match translate::ai(&root, &read_arg(text), &read_arg(from), &read_arg(to)) {
            Ok(result) => to_c_string(serde_json::to_string(&result).unwrap_or_else(|_| {
                r#"{"error":"译文序列化失败"}"#.to_string()
            })),
            Err(reason) => {
                eprintln!("[lunac-translate] AI 补漏失败: {reason}");
                to_c_string(translate_error_json(&reason))
            }
        }
    })
}

/// 文件转换计划：`kind` / `targets[]` / `error` / `engine` / `engineFound`（JSON 对象）。
///
/// `kind` = image / audio / video / pdf / unknown；`targets` 已去掉源扩展名本身；
/// 后缀不支持时 `targets` 为空且 `error` 是一句人话；找不到引擎不算不能转，
/// 只把 `engineFound` 置 false（面板据此禁用按钮并显示装法）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_convert_plan(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_convert_plan", || {
        let plan = convert::plan(&read_arg(path));
        to_c_string(serde_json::to_string(&plan).unwrap_or_else(|_| {
            r#"{"kind":"unknown","targets":[],"error":"转换计划序列化失败","engine":"","engineFound":false}"#
                .to_string()
        }))
    })
}

/// 执行一次文件转换：`ok` / `outputPath` / `error`（JSON 对象）。
///
/// 阻塞到子进程结束（分钟级），Dart 侧必须放进后台 isolate；
/// 失败不 panic，`error` 里带引擎 stderr 摘要（最多 500 字符）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_convert_run(
    src: *const c_char,
    target: *const c_char,
    out_dir: *const c_char,
) -> *mut c_char {
    ffi_str_guard("lunac_convert_run", || {
        match convert::run(&read_arg(src), &read_arg(target), &read_arg(out_dir)) {
            Ok(output) => to_c_string(
                serde_json::json!({ "ok": true, "outputPath": output, "error": "" }).to_string(),
            ),
            Err(reason) => {
                eprintln!("[lunac-convert] 转换失败: {reason}");
                to_c_string(
                    serde_json::json!({ "ok": false, "outputPath": "", "error": reason }).to_string(),
                )
            }
        }
    })
}

/// 当前转换进度：`running` / `percent`（`-1` = 不知道总时长）/ `totalMs` / `cancelled`。
///
/// Dart 侧每 300ms 轮询一次（C ABI 没有事件总线）；只读内存状态，不阻塞。
#[no_mangle]
pub extern "C" fn lunac_convert_progress() -> *mut c_char {
    ffi_str_guard("lunac_convert_progress", || {
        to_c_string(convert::progress_json())
    })
}

/// 取消当前转换（按 pid 杀 ffmpeg 进程树 + 删半成品）。没有在跑时是 no-op。
#[no_mangle]
pub extern "C" fn lunac_convert_cancel() -> *mut c_char {
    ffi_str_guard("lunac_convert_cancel", || {
        match convert::cancel() {
            Ok(()) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(serde_json::json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 按页签弹多选文件框（v1 转换窗口的「点击输入框选文件」）。
///
/// 入参是页签 kind（`pdf` / `video` / `extract` / `audio`）；返回 JSON 数组。
/// 取消 = 空数组。返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_convert_pick_files(kind: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_convert_pick_files", || {
        let files = convert::pick_inputs(&read_arg(kind));
        to_c_string(serde_json::to_string(&files).unwrap_or_else(|_| "[]".to_string()))
    })
}

/// 弹系统的「选择文件夹」对话框（转换保存目录）。返回路径字符串；取消 = 空串。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_convert_pick_out_dir() -> *mut c_char {
    ffi_str_guard("lunac_convert_pick_out_dir", || {
        to_c_string(convert::pick_out_dir())
    })
}

/// OCR 引擎状态：`installed` / `enginePath` / `searchPaths`（JSON 对象字符串）。
///
/// 面板据此决定「开始识别」是否可用，并在未安装时列出搜索过的路径。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_ocr_status() -> *mut c_char {
    ffi_str_guard("lunac_ocr_status", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(ocr::status_json(&root))
    })
}

/// OCR 单图识别：起 PaddleOCR-json 子进程，返回 `text` / `lines[]` / `error`。
///
/// `text` = 按行合并的结果；`error` 为空 = 成功（可能图里没有文字）。
/// 失败不 panic，只把「哪一步没成 + 用户能做什么」放进 `error`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_ocr_image(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_ocr_image", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match ocr::recognize_image(&root, read_arg(path).trim(), "chs") {
            Ok(lines) => to_c_string(
                serde_json::json!({
                    "text": lines.join("\n"),
                    "lines": lines,
                    "error": serde_json::Value::Null,
                })
                .to_string(),
            ),
            Err(reason) => {
                eprintln!("[lunac-ocr] 识别失败: {reason}");
                to_c_string(
                    serde_json::json!({
                        "text": "",
                        "lines": Vec::<String>::new(),
                        "error": reason,
                    })
                    .to_string(),
                )
            }
        }
    })
}

/// OCR「选择文件」：系统单选框（图片过滤）。返回路径；取消 = 空串。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_ocr_pick_image() -> *mut c_char {
    ffi_str_guard("lunac_ocr_pick_image", || {
        to_c_string(ocr::pick_image())
    })
}

/// OCR「截屏识别」：拉起系统截图浮层并等剪贴板出现新图（阻塞，最长 `timeout_ms`）。
///
/// 返回 JSON：`{"path":"...","error":""}`。要等用户框选，Dart 侧必须放进后台 isolate。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_ocr_capture_screen(timeout_ms: u64) -> *mut c_char {
    ffi_str_guard("lunac_ocr_capture_screen", || {
        let timeout = std::time::Duration::from_millis(timeout_ms.clamp(5_000, 120_000));
        to_c_string(ocr::capture_screen(timeout))
    })
}

/// 本地音乐：添加 / 移除曲库目录 + 选择目录。
///
/// v1 的「本地音乐」用 `media_lib.rs` 的 `roots` 表管理曲库（`<exe 根>/ModuleData/music/media.db`）；
/// v2 的读写实现已在 `music.rs`，这里只是把它交给面板（此前没有入口）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_add_root(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_add_root", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match music::add_root(&root, &read_arg(path)) {
            Ok(normalized) => {
                to_c_string(json!({ "ok": true, "path": normalized, "error": "" }).to_string())
            }
            Err(reason) => to_c_string(json!({ "ok": false, "path": "", "error": reason }).to_string()),
        }
    })
}

/// 移除曲库目录（幂等）。返回 JSON：`{ ok, error }`。
#[no_mangle]
pub extern "C" fn lunac_music_remove_root(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_remove_root", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match music::remove_root(&root, &read_arg(path)) {
            Ok(()) => to_c_string(json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 弹系统的「选择文件夹」（曲库目录）。取消 = 空串。
#[no_mangle]
pub extern "C" fn lunac_music_pick_root() -> *mut c_char {
    ffi_str_guard("lunac_music_pick_root", || {
        to_c_string(convert::pick_dir_with_title("选择音乐曲库目录"))
    })
}

/// 弹系统的「选择文件夹」（AI 工作区）。取消 = 空串。
///
/// 与曲库目录共用 `convert::pick_dir_with_title`（同一个 shell32 手写 ABI）——
/// 不为了选目录再抄一份对话框代码（`forbidden.md` §禁用 62）。
#[no_mangle]
pub extern "C" fn lunac_pick_workspace() -> *mut c_char {
    ffi_str_guard("lunac_pick_workspace", || {
        to_c_string(convert::pick_dir_with_title("选择工作区目录"))
    })
}

/// 工作区指纹（命令类产出识别，§待办 3-28.13 ②）。返回
/// `{ok, truncated, entries:{相对路径:"大小:改动ms"}}`；抓帧只看元数据、不读内容。
#[no_mangle]
pub extern "C" fn lunac_workspace_fingerprint() -> *mut c_char {
    ffi_str_guard("lunac_workspace_fingerprint", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(sandbox::workspace_fingerprint_json(&root))
    })
}

/// 本地音乐媒体库（JSON：`tracks[]` / `roots[]` / `error`）。
///
/// 扫描 v1 用户添加过的曲库目录（`<exe 根>\ModuleData\music\media.db` 的 `roots` 表）
/// 与系统音乐目录；曲目含标题 / 艺术家 / 专辑 / 时长 / 路径 / 缓存封面绝对路径。
/// 可能耗秒级（读标签），Dart 侧必须放进后台 isolate。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_library() -> *mut c_char {
    ffi_str_guard("lunac_music_library", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(music::library_json(&root))
    })
}

/// 同名 `.lrc` 歌词（JSON：`lines[]`（`timeMs` / `text`）/ `error`）。
///
/// 入参是**音频文件路径**；同目录同名 `.lrc` 存在时解析，不存在时 `lines` 为空
/// 且 `error` 为 null（面板显示「未找到歌词」）。编码容错见 `music::decode_lyrics_bytes`。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_lyrics(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_lyrics", || {
        to_c_string(music::lyrics_json(&read_arg(path)))
    })
}

/// 在线歌词（LRCLIB → LRCLIB 搜索 → 网易云兜底，与 v1 三级口径一致）。
///
/// 入参 JSON：`{"title":"…","artist":"…","album":"…","duration":238.0}`（专辑 / 时长可省）。
/// 返回 JSON：`found / instrumental / source / track / artist / album / duration /
/// lines[]（timeMs, text，直接复用本地 LRC 的时间轴口径）/ plain / error`。
///
/// 会**发网络请求**（超时 8s）：Dart 侧在 worker isolate 里调，不冻 UI。
/// 三级全落空是 `found:false` + `error:null` —— 那是「没找到歌词」，不是错误。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_lyrics_online(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_lyrics_online", || {
        to_c_string(music_online::online_lyrics_json(&read_arg(json)))
    })
}

/// Spotify 在线库状态：是否已连接 / 账号名 / 429 硬闸 / 回调地址。
#[no_mangle]
pub extern "C" fn lunac_music_spotify_state() -> *mut c_char {
    ffi_str_guard("lunac_music_spotify_state", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(music_spotify::state_json(&root))
    })
}

/// 开始 Spotify 授权（PKCE）：起环回回调 + 打开浏览器，立即返回授权链接。
///
/// 结果由面板轮询 `lunac_music_spotify_state` 的 `connected` / `pending` 得到。
#[no_mangle]
pub extern "C" fn lunac_music_spotify_connect() -> *mut c_char {
    ffi_str_guard("lunac_music_spotify_connect", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(music_spotify::connect_json(&root))
    })
}

/// 断开 Spotify（清空本地令牌；`config/music.json` 里的其它键保留）。
#[no_mangle]
pub extern "C" fn lunac_music_spotify_disconnect() -> *mut c_char {
    ffi_str_guard("lunac_music_spotify_disconnect", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(music_spotify::disconnect_json(&root))
    })
}

/// Spotify Web API 通用调用：`{action, …}` → `{ok, error, data}`。
///
/// `action`：`status` / `playlists` / `playlist_tracks` / `queue` / `liked` / `devices` /
/// `search` / `control` / `play` / `transfer` / `resume`。
/// **会发网络请求**（超时 15s）：Dart 侧在 worker isolate 里调。
#[no_mangle]
pub extern "C" fn lunac_music_spotify_call(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_spotify_call", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(music_spotify::call_json(&root, &read_arg(json)))
    })
}

/// 保存「自己的 Client ID / 回调端口」：入参 `{clientId?, port?}` → `{ok,error}`。
///
/// 两个字段都是可选的（缺省 = 别动）；换 Client ID 或端口会清掉旧令牌。
#[no_mangle]
pub extern "C" fn lunac_music_spotify_config(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_spotify_config", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&read_arg(json)) else {
            return to_c_string(
                serde_json::json!({ "ok": false, "error": "参数不是合法 JSON" }).to_string(),
            );
        };
        let client_id = value.get("clientId").and_then(|v| v.as_str());
        let port = match value.get("port") {
            None | Some(serde_json::Value::Null) => None,
            Some(item) => match item.as_u64().and_then(|n| u16::try_from(n).ok()) {
                Some(n) => Some(n),
                None => {
                    return to_c_string(
                        serde_json::json!({ "ok": false, "error": "端口不合法（要 1024–65535）" })
                            .to_string(),
                    )
                }
            },
        };
        match music_spotify::save_settings(&root, client_id, port) {
            Ok(()) => to_c_string(serde_json::json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(
                serde_json::json!({ "ok": false, "error": reason }).to_string(),
            ),
        }
    })
}

/// 自定义队列（`config/music-queues.json`）：`queues[]` / `error`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_queues() -> *mut c_char {
    ffi_str_guard("lunac_music_queues", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(music::queues_json(&root))
    })
}

/// 覆盖写全部自定义队列（入参 `{"queues":[{id,name,paths}]}`）。
///
/// 返回 `{ok,error,queues[]}`（收敛后的队列回给面板直接采用）。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_save_queues(json: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_save_queues", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match music::save_queues(&root, &read_arg(json)) {
            Ok(queues) => to_c_string(
                serde_json::json!({ "ok": true, "error": "", "queues": queues }).to_string(),
            ),
            Err(reason) => to_c_string(
                serde_json::json!({ "ok": false, "error": reason, "queues": [] }).to_string(),
            ),
        }
    })
}

/// 导入 `.m3u/.m3u8/.pls`：返回 `{ok,canceled,name,paths[],error}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_import_playlist() -> *mut c_char {
    ffi_str_guard("lunac_music_import_playlist", || {
        to_c_string(music::import_playlist_json())
    })
}

/// 解析应用内选择器选中的播放列表路径：返回 `{ok,canceled,name,paths[],error}`。
#[no_mangle]
pub extern "C" fn lunac_music_import_playlist_path(path: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_music_import_playlist_path", || {
        to_c_string(music::import_playlist_path_json(&read_arg(path)))
    })
}

/// 弹出多选框选音频文件（新建队列）：返回 `{ok,paths[],error}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_music_pick_files() -> *mut c_char {
    ffi_str_guard("lunac_music_pick_files", || {
        to_c_string(music::pick_audio_files_json())
    })
}
