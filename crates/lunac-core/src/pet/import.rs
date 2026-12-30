use super::*;

// ══════════════════════════════════════════════════════════════════
//  导入整个模型文件夹
// ══════════════════════════════════════════════════════════════════

/// 递归找 `*.model3.json`（深度 ≤ 5、条目 ≤ 2000，按路径排序）。
///
/// 用户口径（docs/pet-architecture.md）：换模型必须给**整个文件夹**，纹理 / vtube /
/// cdi3 / 动作都跟着走 —— 所以这里扫全树，而不是只看根目录。
pub fn find_model3_files(dir: &str) -> Vec<std::path::PathBuf> {
    const MAX_DEPTH: usize = 5;
    const MAX_FILES: usize = 2000;
    let root = std::path::PathBuf::from(dir);
    if !root.is_dir() {
        return Vec::new();
    }
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    let mut queue: std::collections::VecDeque<(std::path::PathBuf, usize)> =
        std::collections::VecDeque::new();
    queue.push_back((root, 0));
    while let Some((current, depth)) = queue.pop_front() {
        if out.len() >= MAX_FILES {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < MAX_DEPTH {
                    queue.push_back((path, depth + 1));
                }
                continue;
            }
            let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            if name.to_ascii_lowercase().ends_with(".model3.json") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// 导入**整个模型文件夹**：递归找 `*.model3.json` → 校验 → 写配置 → 广播 `apply`。
///
/// 返回 `{ok, model, info, scan, count}`；没有可用模型时 `{ok:false, error, count}`。
/// 多个模型时取路径排序第一个，并在 `count` 里如实告诉调用方还有几个候选。
pub fn import_model_folder(dir: &str) -> String {
    let trimmed = dir.trim();
    if trimmed.is_empty() {
        return json!({ "ok": false, "error": "没有给文件夹路径" }).to_string();
    }
    let folder = std::path::Path::new(trimmed);
    if !folder.is_dir() {
        return json!({ "ok": false, "error": "不是一个文件夹" }).to_string();
    }
    let candidates = find_model3_files(trimmed);
    if candidates.is_empty() {
        return json!({
            "ok": false,
            "error": "这个文件夹里没有 *.model3.json",
            "count": 0,
        })
        .to_string();
    }
    let mut chosen = None;
    let mut last_reason = String::new();
    for path in &candidates {
        let info = read_model_info(path);
        if info.ok {
            chosen = Some((path.clone(), info));
            break;
        }
        last_reason = info.reason;
    }
    let Some((model_path, info)) = chosen else {
        return json!({
            "ok": false,
            "error": format!("找到 {} 个 model3.json，但没有一个能载入：{last_reason}",
                candidates.len()),
            "count": candidates.len(),
        })
        .to_string();
    };
    let model_text = model_path.to_string_lossy().to_string();
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.model = model_text.clone();
    // 模型优先于图片（v1 同口径）：导入模型后清掉图片，免得旧图继续占着显示窗。
    cfg.image = String::new();
    cfg = cfg.normalize();
    if let Err(e) = save_config(&root, &cfg) {
        return json!({ "ok": false, "error": e }).to_string();
    }
    let scan = scan_model_folder(trimmed).unwrap_or_else(|_| json!({}));
    // CMD-060 Item 1：文件夹里自带的 `*.vtube.json` 热键表**自动导入**，
    // 整表替换旧的（重新导入同一个文件夹也必须得到同一份，不能新旧混在一起）。
    let model_dir = model_path
        .parent()
        .map(|dir| dir.to_path_buf())
        .unwrap_or_else(|| folder.to_path_buf());
    let hotkeys = import_hotkeys_from_folder(&model_dir);
    // 单文件 `lunac.pet.json` 自动迁移：模型一导入就把同目录的 `*.vtube.json`
    // 与旧版 `lunac-live2d/lunac.hotkeys.json` 合并进这一个文件。
    let _ = migrate_model_pet(&model_dir);
    // 控制台的热键 / 动作 / 表情要整份刷新：先清掉元数据缓存与旧列表。
    if let Ok(mut slot) = MODEL_META.lock() {
        *slot = None;
    }
    push_broadcast(true, json!({ "type": "model-meta", "meta": null }));
    push_broadcast(true, builtin_console_state());
    // 热键要在**显示窗线程**上重注册：`RegisterHotKey` 绑的是窗口线程的
    // 线程级消息队列，跨线程调它会静默失败（旧的 `reload_hotkeys()` 就是这样）。
    notify_window(WM_PET_RELOAD_HOTKEYS, 0);
    // P0 + CMD-062 Item 2：**不要**在这里广播 `apply`。
    //
    // 之前是先 `broadcast_value(config_reload_payload)` 再 `WM_PET_APPLY`：显示窗
    // 先收到 `apply` 去挂模型，可窗口线程的 `UI.config` 还是旧模型 ⇒ `/fs/<hex>`
    // 白名单按旧配置判，新模型的纹理全 403，页面报「挂载失败」、形象空白。
    // 现在只投 `WM_PET_APPLY`（`wparam = 1`）：窗口线程先更新 `UI.config`，
    // 再发**唯一一条**带 `reloadModel: true` 的 `apply`（见该分支）。
    notify_window(WM_PET_APPLY, 1);
    json!({
        "ok": true,
        "model": model_text,
        "info": info,
        "scan": scan,
        "hotkeys": hotkeys,
        "count": candidates.len(),
    })
    .to_string()
}

/// 把模型目录（递归）里所有 `*.vtube.json` 的热键**全新**导入到
/// `<模型目录>/lunac-live2d/lunac.hotkeys.json`。
///
/// 返回导入条数（没有可用文件时写一份空表并返回 0 —— 上次导入的热键属于旧模型，
/// 留着只会让用户按出旧模型的动作用）。
pub fn import_hotkeys_from_folder(model_dir: &std::path::Path) -> usize {
    let mut hotkeys: Vec<Value> = Vec::new();
    for path in find_vtube_files(model_dir) {
        let (items, _) = read_vtube_hotkeys(&path.to_string_lossy());
        for item in items {
            // `id` 里的序号是按文件内条目重排的，跨文件会撞号：换成本表里的序号。
            let mut item = item;
            if let Value::Object(map) = &mut item {
                map.insert("id".to_string(), json!(format!("vtube-{}", hotkeys.len() + 1)));
            }
            hotkeys.push(item);
        }
    }
    let normalized = normalize_hotkeys(Some(&Value::Array(hotkeys)));
    let _ = persist_hotkeys(model_dir, &normalized);
    normalized.len()
}

/// 「模型调试」一条指令：表情 / 参数，转发给桌宠窗的 WebView，并按需落盘。
///
/// 入参是 JSON 对象：
/// - `{"expression":"smile"}` 换表情（空串 = 还原）；
/// - `{"param":{"id":"ParamAngleX","value":12}}` 钉一个参数值；
/// - `persist:false` = 只预览不落盘（拖滑块时用），缺省写盘。
///
/// 落盘键与 v1 一致：`expressions[<model>] / params[<model>][<id>]`（存在 `extra` 里原样保留）。
/// 桌宠窗没开时**仍然落盘**并如实回 `open:false`（v1：值会记住，显示后生效）。
pub fn debug_json(payload: &str) -> String {
    let value: Value = match serde_json::from_str(payload) {
        Ok(v @ Value::Object(_)) => v,
        _ => return json!({ "ok": false, "error": "调试指令必须是 JSON 对象" }).to_string(),
    };
    let root = exe_root();
    let mut cfg = load_config(&root);
    let model = cfg.model.clone();
    if model.is_empty() {
        return json!({ "ok": false, "error": "还没有选 Live2D 模型" }).to_string();
    }
    let persist = value.get("persist").and_then(|v| v.as_bool()).unwrap_or(true);
    let mut changed = false;
    if let Some(expression) = value.get("expression").and_then(|v| v.as_str()) {
        let mut map = cfg
            .extra
            .get("expressions")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let name = expression.trim();
        if name.is_empty() {
            changed = map.remove(&model).is_some();
        } else {
            map.insert(model.clone(), Value::String(name.to_string()));
            changed = true;
        }
        cfg.extra.insert("expressions".into(), Value::Object(map));
    }
    if let Some(param) = value.get("param") {
        let id = param
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let number = param.get("value").and_then(|v| v.as_f64());
        let Some(number) = number else {
            return json!({ "ok": false, "error": "参数指令缺 value" }).to_string();
        };
        if id.is_empty() {
            return json!({ "ok": false, "error": "参数指令缺 id" }).to_string();
        }
        let mut all = cfg
            .extra
            .get("params")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let mut one = all
            .get(&model)
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        one.insert(id, json!(number));
        all.insert(model.clone(), Value::Object(one));
        cfg.extra.insert("params".into(), Value::Object(all));
        changed = true;
    }
    if changed && persist {
        if let Err(e) = save_config(&root, &cfg) {
            return json!({ "ok": false, "error": e }).to_string();
        }
    }
    let open = PET_HWND.load(Ordering::SeqCst) != 0;
    if open {
        let message = json!({ "type": "debug", "action": value }).to_string();
        if let Ok(mut queue) = PET_DEBUG_OUT.lock() {
            queue.push(message);
        }
        notify_window(WM_PET_DEBUG, 0);
    }
    json!({ "ok": true, "error": "", "open": open }).to_string()
}

/// 事件队列（控制台 / 主页面轮询）：返回 JSON 数组字符串并清空。
pub fn poll_events() -> String {
    let list = PET_EVENTS
        .lock()
        .map(|mut l| std::mem::take(&mut *l))
        .unwrap_or_default();
    format!("[{}]", list.join(","))
}

// ══════════════════════════════════════════════════════════════════
//  页面消息订阅（Track A）：Electron 桌宠窗的事件流
// ══════════════════════════════════════════════════════════════════
//
// 旧通道（`PET_DEBUG_OUT` + `PostMessage`）只有 Win32 + WebView2 的桌宠窗才消费：
// Electron 模式下窗在 renderer 里，`PET_HWND` 恒为 0 —— `tts-start` / `tts-done` /
// `mouth` 会被静默丢掉，气泡朗读指示与口型同步整条链路哑掉。
//
// 这里补一条进程内广播：`send_page_message` 无论窗口状态如何都向每个订阅者投一份，
// daemon 的 `GET /api/pet/events`（SSE 长连接）是唯一消费者。同步 `mpsc` 通道 +
// `Mutex` 即可，不需要 tokio（daemon 的 HTTP 层是逐连接标准线程）。

/// 每个订阅者的队列深度：口型约 30ms 一条，128 条 ≈ 4 秒余量；发送方从不阻塞。
const PAGE_SUBSCRIBER_QUEUE: usize = 128;

/// 当前活着的订阅者（daemon 每条 SSE 连接一个）。
static PAGE_SUBSCRIBERS: std::sync::OnceLock<Mutex<Vec<std::sync::mpsc::SyncSender<String>>>> =
    std::sync::OnceLock::new();

fn page_subscribers() -> &'static Mutex<Vec<std::sync::mpsc::SyncSender<String>>> {
    PAGE_SUBSCRIBERS.get_or_init(|| Mutex::new(Vec::new()))
}

/// 订阅页面消息（`tts-start` / `tts-done` / `mouth` / … 的原始 JSON 字符串）。
///
/// 调用方 drop 掉返回的 [`std::sync::mpsc::Receiver`] 表示断开：下一次广播会把它从
/// 订阅表里剔除（`TrySendError::Disconnected`）。
pub fn subscribe_page_messages() -> std::sync::mpsc::Receiver<String> {
    let (tx, rx) = std::sync::mpsc::sync_channel(PAGE_SUBSCRIBER_QUEUE);
    if let Ok(mut list) = page_subscribers().lock() {
        list.push(tx);
    }
    rx
}

/// 当前订阅者数量（单测 / 诊断：确认断开的连接没有滞留在表里）。
pub fn page_subscriber_count() -> usize {
    page_subscribers().lock().map(|list| list.len()).unwrap_or(0)
}

/// 把一条消息投给所有订阅者，顺手剔除已经断开的（客户端关掉了 SSE 连接）。
fn broadcast_page_message(text: &str) {
    let mut list = match page_subscribers().lock() {
        Ok(list) => list,
        Err(_) => return,
    };
    list.retain(|tx| match tx.try_send(text.to_string()) {
        Ok(()) => true,
        // 队列满 = 这条连接一时跟不上（比如口型帧洪峰）：丢这一帧保活，别把它踢下线。
        Err(std::sync::mpsc::TrySendError::Full(_)) => true,
        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => false,
    });
}

/// 往桌宠 WebView 发一条消息：旧通道（`PET_HWND != 0` 时的队列 + 窗口消息）照旧，
/// 同时无条件推给所有事件流订阅者。窗口没开返回 false。
pub fn send_page_message(value: Value) -> bool {
    let text = value.to_string();
    let open = PET_HWND.load(Ordering::SeqCst) != 0;
    if open {
        if let Ok(mut queue) = PET_DEBUG_OUT.lock() {
            queue.push(text.clone());
        }
        notify_window(WM_PET_DEBUG, 0);
    }
    broadcast_page_message(&text);
    open
}

/// 口型同步（CMD-035）：把 `0..1` 的张口度推给桌宠窗的模型。
///
/// `level < 0` = 合嘴（引擎侧 `setMouthOpen(null)`）。窗口没开 ⇒ 静默丢弃（没有窗就
/// 没有嘴要动，攒着会在下次开窗时突然抽一下）。由 `pet_voice` 的播放线程按 ~30ms 推进。
pub fn set_mouth_open(level: f32) -> bool {
    let value = if level.is_finite() && level >= 0.0 {
        (level as f64).clamp(0.0, 1.0)
    } else {
        -1.0
    };
    send_page_message(json!({
        "type": "mouth",
        "value": if value < 0.0 { Value::Null } else { json!(value) },
    }))
}

/// 朗读结束（CMD-035）：通知页面做收尾（合嘴 + 气泡上的朗读指示）。
pub fn tts_done(ok: bool, message: &str) -> bool {
    send_page_message(json!({
        "type": "tts-done",
        "ok": ok,
        "message": message,
    }))
}

/// AI 工具动作桥（CMD-035 Item 4）：`PetControl` 的名字 → 桌宠窗的 `ai-action`。
///
/// 合法类型与 agent 侧 `PetControl` 一致（`hotkey` / `motion` / `param` / `expression` /
/// `artmeshColor`），外加本页支持的 `chain`，以及正文 `[名字]` 标签的回退口径 `auto`。
/// 其余值原样透传只会让页面白跑一趟，所以这里直接退回错误。
/// `value` 非有限数（NaN）= 不带值（JSON 里不能出现 NaN）。
pub fn ai_action_json(action: &str, name: &str, value: f64) -> String {
    const ACTIONS: [&str; 7] = [
        "auto",
        "hotkey",
        "motion",
        "param",
        "expression",
        "artmeshColor",
        "chain",
    ];
    let action = action.trim();
    if !ACTIONS.contains(&action) {
        return json!({ "ok": false, "error": format!("未知的 AI 动作类型：{action}") })
            .to_string();
    }
    let name = name.trim();
    if name.is_empty() && action != "auto" {
        return json!({ "ok": false, "error": "缺少动作名" }).to_string();
    }
    let mut payload = Map::new();
    payload.insert("type".into(), json!("ai-action"));
    payload.insert("action".into(), json!(action));
    payload.insert("name".into(), json!(name));
    if value.is_finite() {
        payload.insert("value".into(), json!(value));
    }
    let open = PET_OPEN.load(Ordering::SeqCst);
    if open {
        broadcast_value(Value::Object(payload));
    }
    json!({
        "ok": open,
        "open": open,
        "error": if open { "" } else { "桌宠窗没开" },
    })
    .to_string()
}

/// 请求桌宠窗的引擎报一份「运行时参数表」（新建动作模板用）。
pub fn request_core_ids() -> String {
    let open = send_page_message(json!({ "type": "coreIds" }));
    json!({
        "ok": open,
        "open": open,
        "error": if open { "" } else { "桌宠窗没开：先显示一次桌宠，让引擎读出参数表" },
    })
    .to_string()
}

/// 用系统默认浏览器打开一个外部链接（`ShellExecuteW("open", …)`）。
///
/// 只给语音页的「手动下载」链接用：`https://` 由调用方先校验，这里只负责投递。
/// 不弹控制台窗口，也不阻塞（`HSTRING` 在这层已经转换好）。
pub(crate) fn open_external(url: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows::core::HSTRING;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let verb = HSTRING::from("open");
        let target = HSTRING::from(url.trim());
        let code = unsafe { ShellExecuteW(None, &verb, &target, None, None, SW_SHOWNORMAL) };
        // ShellExecuteW 约定：返回值 > 32 才算成功。
        code.0 as isize > 32
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = url;
        false
    }
}

/// 播放 `Lunac` 合成组里的第 `index` 个动作（行号 = `list_motion_files` 顺序）。
pub fn play_motion(index: u32) -> String {
    let open = send_page_message(json!({ "type": "motion", "index": index }));
    json!({
        "ok": open,
        "open": open,
        "error": if open { "" } else { "桌宠窗没开" },
    })
    .to_string()
}

/// 当前是不是「不该打扰用户」的场合（CMD-062 Item 1）。
///
/// 全屏应用 / D3D 游戏 / 演示 / 录制（系统把它报成 busy）—— 这些场景下弹气泡既是
/// 打扰也是穿帮，主动反应一律跳过。判断交给系统的 `SHQueryUserNotificationState`，
/// 比自己比对窗口尺寸可靠得多（浏览器全屏、无边框全屏游戏都能认出来）。
pub fn is_fullscreen_or_dnd() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::{
            SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE,
            QUNS_RUNNING_D3D_FULL_SCREEN,
        };
        match unsafe { SHQueryUserNotificationState() } {
            Ok(state) => {
                state == QUNS_BUSY
                    || state == QUNS_RUNNING_D3D_FULL_SCREEN
                    || state == QUNS_PRESENTATION_MODE
            }
            // 查不出来就当「可以打扰」：宁可偶尔多搭一句话，也别让功能整体哑掉。
            Err(_) => false,
        }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 在 `wait` 预算内等指定 `type` 的页面消息到达订阅者。
    fn wait_for(page_type: &str, rx: &std::sync::mpsc::Receiver<String>) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let Ok(text) = rx.recv_timeout(left) else {
                break;
            };
            let Ok(value) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if value.get("type").and_then(Value::as_str) == Some(page_type) {
                return true;
            }
        }
        false
    }

    /// Electron 桌宠窗没有 `PET_HWND`（窗在 renderer 里）：`send_page_message` 仍必须
    /// 把 `tts-start` / `tts-done` / `mouth` 投给订阅者，否则语音事件到不了桌宠窗。
    #[test]
    fn page_message_broadcast_reaches_pet_voice_subscribers_without_a_window() {
        let baseline = page_subscriber_count();
        let rx = subscribe_page_messages();
        assert_eq!(page_subscriber_count(), baseline + 1);
        // `PET_HWND == 0` = Electron 模式；旧通道的返回值照旧是 false。
        PET_HWND.store(0, Ordering::SeqCst);
        assert!(!send_page_message(json!({ "type": "tts-start", "durationMs": 1200 })));
        assert!(!tts_done(true, ""));
        assert!(!set_mouth_open(0.5));
        assert!(
            wait_for("tts-start", &rx),
            "tts-start 必须到达订阅者（PET_HWND == 0）"
        );
        assert!(wait_for("tts-done", &rx), "tts-done 必须到达订阅者");
        assert!(wait_for("mouth", &rx), "mouth 必须到达订阅者");

        // 客户端断开（drop receiver）后，下一次广播要把它清出订阅表。
        drop(rx);
        broadcast_page_message("{\"type\":\"tts-done\"}");
        assert_eq!(page_subscriber_count(), baseline, "断开的订阅者必须被剔除");
    }
}

