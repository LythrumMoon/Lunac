use super::*;

pub(super) fn handle_display_message(hwnd: HWND, kind: &str, msg: &Value) {
    match kind {
        "ready" => {
            UI.with(|ui| {
                let mut state = ui.borrow_mut();
                state.page_ready = true;
                let cfg = state.config.clone();
                if let Some(webview) = &state.webview {
                    let payload = config_payload(&cfg);
                    let _ = unsafe { webview.PostWebMessageAsJson(&HSTRING::from(payload)) };
                }
            });
        }
        "drag" => {
            unsafe { let _ = PostMessageW(Some(hwnd), WM_PET_DRAG, WPARAM(0), LPARAM(0)); }
        }
        // 拖右下角（CMD-035 Item 1）：累加位移后请窗口线程改尺寸（拖动中不落盘）。
        "resize" => {
            let dx = msg.get("dx").and_then(Value::as_f64).unwrap_or(0.0);
            let dy = msg.get("dy").and_then(Value::as_f64).unwrap_or(0.0);
            let dx = if dx.is_finite() { dx.round() as i32 } else { 0 };
            let dy = if dy.is_finite() { dy.round() as i32 } else { 0 };
            if dx != 0 || dy != 0 {
                RESIZE_DELTA.with(|slot| {
                    let mut pending = slot.borrow_mut();
                    pending.0 += dx;
                    pending.1 += dy;
                });
                unsafe { let _ = PostMessageW(Some(hwnd), WM_PET_RESIZE, WPARAM(0), LPARAM(0)); }
            }
        }
        "resize-end" => {
            unsafe { let _ = PostMessageW(Some(hwnd), WM_PET_RESIZE_END, WPARAM(0), LPARAM(0)); }
        }
        // 8 方向原生缩放：只认 8 个方向名，其余静默丢弃（名字可能是页面旧版发的）。
        "resize-edge" => {
            let edge = msg.get("edge").and_then(Value::as_str).unwrap_or("");
            if let Some(ht) = edge_hit_test(edge) {
                unsafe {
                    let _ =
                        PostMessageW(Some(hwnd), WM_PET_RESIZE_EDGE, WPARAM(ht as usize), LPARAM(0));
                }
            }
        }
        "scale" => {
            if let Some(value) = msg.get("value").and_then(|v| v.as_f64()) {
                let root = exe_root();
                let mut cfg = load_config(&root);
                cfg.scale = value;
                // 形象偏移跟着一起落盘（Alt+拖动 / Alt+滚轮都走这条）：
                // 只记 scale 的话，重开桌宠形象会跳回中心。
                if let Some(offset) = msg.get("offsetX").and_then(|v| v.as_f64()) {
                    cfg.offset_x = round_offset(offset);
                }
                if let Some(offset) = msg.get("offsetY").and_then(|v| v.as_f64()) {
                    cfg.offset_y = round_offset(offset);
                }
                cfg = cfg.normalize();
                let _ = save_config(&root, &cfg);
                UI.with(|ui| ui.borrow_mut().config = cfg.clone());
                // 页面只回填**联动值**，不回灌 `apply`：否则 `apply` → 回填 → `scale`
                // 消息会自己转圈（用户拖一次滑条刷爆日志）。
                push_event(json!({
                    "type": "shape",
                    "scale": cfg.scale,
                    "offsetX": cfg.offset_x,
                    "offsetY": cfg.offset_y,
                    "rotation": cfg.rotation,
                }));
            }
        }
        "shape-reset" => {
            // 「恢复默认」：scale / 偏移 / 旋转一起回初值，然后两边一起套用。
            let root = exe_root();
            let mut cfg = load_config(&root);
            cfg.scale = 1.0;
            cfg.offset_x = 0.0;
            cfg.offset_y = 0.0;
            cfg.rotation = 0.0;
            cfg = cfg.normalize();
            let _ = save_config(&root, &cfg);
            UI.with(|ui| ui.borrow_mut().config = cfg.clone());
            broadcast_value(json!({
                "type": "apply",
                "config": config_with_extra_motions(&cfg),
            }));
        }
        "model-meta" => {
            // 显示窗把自己的模型能力（参数 / 表情 / 物理 / 部件）报上来，
            // 缓存一份转给控制台：调试页的滑条和表情按钮都靠它生成。
            let meta = msg.get("meta").cloned().unwrap_or(Value::Null);
            cache_model_meta(meta);
        }
        "hide" => {
            let _ = hide();
        }
        // 「打开控制台」：以前只投一条事件给 Flutter，而 Flutter 那边并不认这
        // 个 type ⇒ 用户点了菜单什么都不发生。这里直接开窗，才是真的「打开」。
        "console" => {
            let _ = open_console();
            // `focus: "model"`（来自「更换形象」）：控制台建好之后再把焦点送过去，
            // 否则消息比窗口先到，页面还没挂上监听就丢了。
            // `focus: "model"`（来自「更换形象」）：控制台**已经**开着就直接投递；
            // 还没开就先记账，等它建好、`console-ready` 之后再送 —— 窗口不存在时
            // 发出去的消息没有收件人。
            if msg.get("focus").and_then(Value::as_str) == Some("model") {
                if CONSOLE_HWND.load(Ordering::SeqCst) != 0 {
                    push_broadcast(true, json!({ "type": "focus-model" }));
                } else {
                    CONSOLE_FOCUS_MODEL.store(true, Ordering::SeqCst);
                }
            }
            push_event(json!({ "type": "console" }));
        }
        // 右键菜单里的「置顶」：立刻改 Win32 z 序并落盘，不等下一次 apply。
        "topmost" => {
            let on = msg.get("value") == Some(&Value::Bool(true));
            let root = exe_root();
            let mut cfg = load_config(&root);
            cfg.topmost = on;
            let _ = save_config(&root, &cfg);
            UI.with(|ui| ui.borrow_mut().config = cfg.clone());
            unsafe {
                let insert = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
                let _ = SetWindowPos(
                    hwnd,
                    Some(insert),
                    0,
                    0,
                    0,
                    0,
                    SET_WINDOW_POS_FLAGS(0x0001 | 0x0002 | 0x0010), // NOSIZE|NOMOVE|NOACTIVATE
                );
            }
            // 控制台的开关也要跟着变（两窗看到同一份状态）。
            broadcast_value(json!({
                "type": "apply",
                "config": config_with_extra_motions(&cfg),
            }));
        }
        // 「主动反应」：立刻来一次（CMD-062 Item 1：改成事件驱动 + 静默截图）。
        //
        // 旧实现在这里塞一句硬编码的「嗯？我在。」—— 那不是主动反应，是句空话。
        // 现在走与自动触发完全相同的链路：静默抓一张屏 → 推 `pet-proactive`
        // 给 Dart → 由 AI 看着截图说话。
        "proactive-now" => {
            mark_proactive_interaction();
            fire_proactive("manual");
        }
        "voice-input" => {
            // 语音输入：识别是阻塞几秒的 WinRT 调用，必须离开窗口线程，
            // 否则气泡 / 控件全僵住。结果原样回推 `voice-input-result`，
            // 「填入并发送」还是「气泡报原因」由页面按 `ok / reason` 决定。
            std::thread::spawn(|| {
                let result: Value = serde_json::from_str(&crate::pet_asr::recognize_json())
                    .unwrap_or_else(|e| {
                        json!({
                            "ok": false,
                            "reason": "failed",
                            "error": format!("识别结果解析失败：{e}"),
                        })
                    });
                send_page_message(json!({
                    "type": "voice-input-result",
                    "result": result,
                }));
            });
        }
        "through" => {
            // 页面请求改穿透（菜单里那条 / 唤出菜单时的临时暂停）。
            // `persist=false` 只改窗口样式与钩子，不落盘 —— 临时暂停结束后按
            // 配置恢复（v1 `openMenuFromScreen` 的「临时关穿透」同语义）。
            let on = msg.get("value") == Some(&Value::Bool(true));
            let persist = msg.get("persist") == Some(&Value::Bool(true));
            set_click_through_style(hwnd, on);
            crate::mouse_hook::watch(on);
            UI.with(|ui| {
                let mut state = ui.borrow_mut();
                let mut cfg = state.config.clone();
                cfg.click_through = on;
                state.config = cfg;
            });
            if persist {
                // 走 `apply_json` 的统一口径：落盘 + 广播 + `WM_PET_APPLY`
                // （窗口线程的 `UI.config` 与 Win32 样式一起更新）。
                let _ = apply_json(&json!({ "clickThrough": on }).to_string());
            }
        }
        "coreIds" => {
            push_event(json!({
                "type": "coreIds",
                "ids": msg.get("ids").cloned().unwrap_or(Value::Null),
                "error": msg.get("error").and_then(|v| v.as_str()).unwrap_or(""),
            }));
        }
        // 右键菜单（CMD-062 Item 4）：显示窗只报「按了右键」，菜单在窗口线程里画。
        "context-menu" => {
            notify_window(WM_PET_CONTEXT_MENU, 0);
        }
        // 热键开 / 关（CMD-062 Item 3）从控制台发出：转给显示窗去套上 / 撤销效果。
        // 同一份消息也会被显示窗发到**自己**这条链上（见 `runHotkeyAction` 的
        // 页面侧实现）—— 那时重投一次是幂等的（同一动作再套一次无害）。
        "hotkey-toggle" => {
            let action = msg
                .get("action")
                .cloned()
                .or_else(|| {
                    msg.get("entry")
                        .and_then(|entry| entry.get("action"))
                        .cloned()
                })
                .unwrap_or(Value::Null);
            let active = msg.get("active").is_some_and(|v| v == &Value::Bool(true));
            // 同上：控制台线程里 `post_to_page` 只会投回控制台，显示窗收不到 ——
            // 开关翻面了、盘也写了，模型却一动不动，正是这个 bug 的样子。
            broadcast_value(json!({
                "type": "hotkey-toggle",
                "active": active,
                "action": action,
            }));
        }
        "motion" => {
            push_event(json!({
                "type": "motion",
                "ok": msg.get("ok") == Some(&Value::Bool(true)),
                "error": msg.get("error").and_then(|v| v.as_str()).unwrap_or(""),
            }));
        }
        "quit" => {
            let _ = quit();
        }
        // ── AI 对话栏（CMD-035 Item 1）：气泡里输入的文字转给 Dart 那份 agent 通道 ──
        "pet-chat" => {
            let text = msg
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if !text.is_empty() {
                // 与 v1 同一条链路：事件队列 → `search_page` 的 `_sendPetChat`。
                push_event(json!({ "type": "pet-chat-send", "message": text }));
            }
        }
        "pet-chat-stop" => push_event(json!({ "type": "pet-chat-stop" })),
        "open-chat" => push_event(json!({
            "type": "chat-open",
            "message": msg.get("text").and_then(Value::as_str).unwrap_or(""),
        })),
        // ── 「看一眼屏幕」（CMD-035 Item 2）：抓屏 + 交给 AI 说一句话 ──
        "look-screen" => {
            // CMD-060 Item 6：静默 GDI 抓屏，**不**拉起 Windows 截图工具。
            // 编码整屏 PNG 要几十毫秒，仍然丢给后台线程，别卡窗口线程的消息泵。
            std::thread::spawn(|| {
                let root = exe_root();
                match capture_screen_silent(&root) {
                    Ok(path) => {
                        let text = path.to_string_lossy().to_string();
                        // 与 v1 同一条后续：事件队列 → Dart 侧拿着这张图问 AI ⇒ 气泡说结论。
                        // 路径放在 `message` 里：`PetEvent` 已有该字段，不必为一个事件加列。
                        push_event(json!({ "type": "pet-look-screen", "message": text }));
                        let payload = json!({ "type": "look-screen-done", "ok": true });
                        send_page_message(payload.clone());
                        post_console(payload);
                    }
                    Err(error) => {
                        let payload = json!({
                            "type": "look-screen-done",
                            "ok": false,
                            "error": error,
                        });
                        send_page_message(payload.clone());
                        post_console(payload);
                    }
                }
            });
        }
        // 页面自己算完 `lunac.params.json` 的变化后回写（置顶参数整表保存）。
        "params-save" => {
            let params = msg
                .get("params")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let root = exe_root();
            let cfg = load_config(&root);
            let saved = match pet_model_dir(&cfg.model) {
                Ok(dir) => write_params(&dir, &params).is_ok(),
                Err(_) => false,
            };
            if saved {
                broadcast_value(json!({ "type": "apply",
                    "config": config_with_extra_motions(&cfg) }));
            }
            send_page_message(json!({ "type": "params-saved", "ok": saved }));
        }
        // 单个动作的「循环常驻」开关（CMD-035 Item 3）。
        "idle-motion" => {
            let name = msg.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            let on = msg.get("on") == Some(&Value::Bool(true));
            let root = exe_root();
            let cfg = load_config(&root);
            let payload: Value =
                serde_json::from_str(&set_idle_motion_json(&cfg.model, &name, on))
                    .unwrap_or(Value::Null);
            // 两窗同步：显示窗的引擎按新清单重挂 idle 驱动，控制台重画勾选态。
            broadcast_value(json!({ "type": "apply",
                "config": config_with_extra_motions(&cfg) }));
            post_console(json!({
                "type": "idle-motions",
                "ok": payload.get("ok").cloned().unwrap_or(Value::Bool(false)),
                "idleMotions": payload.get("idleMotions").cloned().unwrap_or(json!([])),
            }));
        }
        "error" => {
            let message = msg
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("未知错误")
                .to_string();
            set_error(message);
        }
        _ => {}
    }
}

