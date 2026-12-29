use super::*;
use event_ring::{classify_output, BackoffState, EventRing, PetEvent, PetOutputKind};

// ── 事件驱动的主动反应（CMD-062 Item 1）────────────────────────────
//
// 不再有「每 N 分钟抓一次屏」的定时器：那个既吵又费钱，用户真正会注意到桌宠的时候
// 是**他刚换了个应用、或者离开很久刚回来**。所以调度线程只看两件事：
//   1. 前台窗口换人（去抖，忽略自己的两个窗和连续 Alt-Tab）；
//   2. 用户离开 ≥ 15 分钟后回来。
// 已经有输入（空闲 < 3s）说明人正在连着敲，这时候闭嘴。全屏 / 游戏 / 演示直接跳过。

/// 主动反应的退避常量（毫秒）：起步 5 分钟，没人理就翻倍，封顶 40 分钟。
pub(crate) const PROACTIVE_BASE_COOLDOWN_MS: u64 = 5 * 60 * 1000;
pub(crate) const PROACTIVE_MAX_COOLDOWN_MS: u64 = 40 * 60 * 1000;
/// 空闲多久算「刚回来」（15 分钟）。
pub(crate) const PROACTIVE_IDLE_RETURN_MS: u64 = 15 * 60 * 1000;
/// 空闲低于这个值 = 用户正在连续操作，不打扰。
pub(crate) const PROACTIVE_TYPING_BURST_MS: u64 = 3 * 1000;
/// 前台窗口切换的去抖窗口（Alt-Tab 连按不会每次都触发）。
pub(crate) const PROACTIVE_SWITCH_DEBOUNCE_MS: u64 = 8 * 1000;

// ── 非问答式事件流（Wave 2 · W2-3）──────────────────────────────────
/// 原始事件的本地环形队列（定长 30 条 / 5 分钟窗，纯内存 0 LLM 消耗）。
static PET_EVENT_RING: Mutex<EventRing> = Mutex::new(EventRing::new());
/// 门控放行后待随下一次 `pet-proactive` 发出去的 `[DELTA]` 文本。
static PET_PENDING_DELTA: Mutex<Option<String>> = Mutex::new(None);
/// `[SKIP]` 退避状态机（2m → 4m → 8m 封顶）。
static PET_SKIP_BACKOFF: Mutex<Option<BackoffState>> = Mutex::new(None);
/// 退避截止时刻（毫秒）：之前不主动打扰。
static PET_SKIP_UNTIL_MS: Mutex<u64> = Mutex::new(0);

/// 当前 `[SKIP]` 退避时长（毫秒）；0 = 没有退避。
pub fn pet_skip_backoff_ms() -> u64 {
    PET_SKIP_BACKOFF
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(BackoffState::current_ms))
        .unwrap_or(0)
}

/// 记一次 `[SKIP]` / `PERFORM_ONLY`：拉长退避并设置「别打扰」截止时刻。
pub fn note_pet_silence() -> u64 {
    let mut backoff = 0u64;
    if let Ok(mut slot) = PET_SKIP_BACKOFF.lock() {
        let state = slot.get_or_insert_with(BackoffState::default);
        backoff = state.note_skip();
    }
    if let Ok(mut until) = PET_SKIP_UNTIL_MS.lock() {
        *until = now_millis().saturating_add(backoff);
    }
    backoff
}

/// 桌宠模型输出的分类入口：`[SKIP]` / `PERFORM_ONLY` 视为一等静默（拉长退避）。
pub fn note_pet_output(text: &str) -> PetOutputKind {
    let kind = classify_output(text);
    if matches!(kind, PetOutputKind::Skip | PetOutputKind::PerformOnly) {
        note_pet_silence();
    }
    kind
}

/// 用户手动发话：`[SKIP]` 退避链复位（下一次该开口就开口）。
pub fn note_pet_user_message() {
    if let Ok(mut slot) = PET_SKIP_BACKOFF.lock() {
        slot.get_or_insert_with(BackoffState::default).reset();
    }
    if let Ok(mut until) = PET_SKIP_UNTIL_MS.lock() {
        *until = 0;
    }
}

/// 当前是否还处在 `[SKIP]` 退避期内。
fn skip_backoff_active(now: u64) -> bool {
    PET_SKIP_UNTIL_MS
        .lock()
        .map(|until| now < *until)
        .unwrap_or(false)
}

/// 把环形队列折叠成差分快照：放行 ⇒ 存下 `[DELTA]` 并返回 `true`；
/// 无实质变化 ⇒ 本地合并丢弃、不发任何请求。
fn stash_pending_delta() -> bool {
    let Ok(mut ring) = PET_EVENT_RING.lock() else {
        return false;
    };
    match ring.gate() {
        Some((_reason, delta)) => {
            if let Ok(mut slot) = PET_PENDING_DELTA.lock() {
                *slot = Some(delta);
            }
            true
        }
        None => {
            ring.coalesce();
            false
        }
    }
}

/// 往环形队列里放一条事件（纯内存，不会触发任何模型调用）。
fn record_pet_event(event: PetEvent) {
    if let Ok(mut ring) = PET_EVENT_RING.lock() {
        ring.push(event);
    }
}

/// 用户上次跟我说话（或点了「主动反应」）—— 退避据此判断「有人理我吗」。
pub fn mark_proactive_interaction() {
    if let Ok(mut slot) = PROACTIVE_LAST_INTERACTION.lock() {
        *slot = now_millis();
    }
    // 有人理我 ⇒ 退避回到最短。
    if let Ok(mut slot) = PROACTIVE_COOLDOWN_MS.lock() {
        *slot = PROACTIVE_BASE_COOLDOWN_MS;
    }
    // 用户手动发话 ⇒ `[SKIP]` 退避链复位（2m → 4m → 8m 重新起算）。
    note_pet_user_message();
}

pub(crate) fn proactive_cooldown_ms() -> u64 {
    PROACTIVE_COOLDOWN_MS
        .lock()
        .map(|value| *value)
        .unwrap_or(PROACTIVE_BASE_COOLDOWN_MS)
        .clamp(PROACTIVE_BASE_COOLDOWN_MS, PROACTIVE_MAX_COOLDOWN_MS)
}

/// 触发之后把退避翻倍（没人理就越来越安静）。
pub(crate) fn grow_proactive_cooldown() {
    if let Ok(mut slot) = PROACTIVE_COOLDOWN_MS.lock() {
        let next = (*slot).max(PROACTIVE_BASE_COOLDOWN_MS) * 2;
        *slot = next.min(PROACTIVE_MAX_COOLDOWN_MS);
    }
}

/// 系统空闲了多久（毫秒）。取 `GetLastInputInfo`，和屏保 / 锁屏同一口径。
///
/// `GetTickCount` 在 `Win32_System_SystemInformation` 这个 feature 下（本 crate 没开），
/// 但它要的只是「同一时基的当前 tick」：用一个进程启动时刻为原点的 `Instant`
/// 换算成毫秒起点即可，`GetTickCount` 的回绕问题也一并消失。
pub(crate) fn system_idle_ms() -> u64 {
    #[cfg(windows)]
    {
        use std::sync::LazyLock;
        use std::time::Instant;
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        static START: LazyLock<Instant> = LazyLock::new(Instant::now);
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if unsafe { GetLastInputInfo(&mut info) }.as_bool() {
            // `GetLastInputInfo.dwTime` 是 32 位 tick（毫秒，回绕）。用 32 位掩码
            // 把它和「当前 tick」放到同一个空间里比较。
            let now_ticks = START.elapsed().as_millis() as u64;
            let last = info.dwTime as u64;
            let mask = u32::MAX as u64;
            return now_ticks.saturating_sub(last & mask) & mask;
        }
        0
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// 当前前台窗口的进程名 + 标题（`(process, title)`，取不到就是空串）。
pub(crate) fn foreground_app() -> (String, String) {
    #[cfg(windows)]
    {
        use windows::core::PWSTR;
        use windows::Win32::Foundation::{CloseHandle, MAX_PATH};
        use windows::Win32::System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
        };
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_invalid() {
                return (String::new(), String::new());
            }
            let mut title_buf = [0u16; 512];
            let title_len = GetWindowTextW(hwnd, &mut title_buf);
            let title = String::from_utf16_lossy(&title_buf[..title_len.max(0) as usize]);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 {
                return (String::new(), title);
            }
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return (String::new(), title);
            };
            let mut buf = [0u16; MAX_PATH as usize];
            let mut size = buf.len() as u32;
            let name = if QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut size,
            )
            .is_ok()
            {
                let full = String::from_utf16_lossy(&buf[..size as usize]);
                full.rsplit(['\\', '/']).next().unwrap_or("").to_string()
            } else {
                String::new()
            };
            let _ = CloseHandle(process);
            (name, title)
        }
    }
    #[cfg(not(windows))]
    {
        (String::new(), String::new())
    }
}

/// 起一次「看一眼屏幕并开口」：抓屏（失败就只发文本）+ 推 `pet-proactive` 事件。
///
/// 在窗口线程里调用（抓屏是 GDI 调用，且有 DPI/会话前提）。返回值只是日志用。
pub(crate) fn fire_proactive(reason: &str) {
    // 这里**不**走 `mark_proactive_interaction`：那是「用户说话」的复位入口，
    // 会把 `[SKIP]` 退避链一起清零 —— 主动开口只该刷新冷却与互动时刻。
    if let Ok(mut slot) = PROACTIVE_LAST_INTERACTION.lock() {
        *slot = now_millis();
    }
    grow_proactive_cooldown();
    let root = exe_root();
    let shot = capture_screen_silent(&root)
        .ok()
        .map(|path| path.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut message = proactive_prompt(reason);
    // 门控放行的 `[DELTA]` 差分快照随本次开口一起送达（≤ 200 字）。
    if let Some(delta) = PET_PENDING_DELTA
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
    {
        message.push_str("\n\n");
        message.push_str(&delta);
    }
    push_event(json!({
        "type": "pet-proactive",
        "message": message,
        "path": shot,
    }));
}

/// 主动开口时发给 AI 的那句话。`reason` 只决定语气，不泄漏给用户。
pub(crate) fn proactive_prompt(reason: &str) -> String {
    match reason {
        "idle-return" => {
            "用户刚离开了一段时间又回来了。用一两句话打个招呼，如果截图里看得出他在忙什么，"
                .to_string()
                + "就顺着那件事说一句（别复述屏幕上的内容，别问「需要我做什么」）。"
        }
        "switch" => {
            "用户刚刚换了正在用的应用。看一眼截图，用一句话自然地点一下你在陪着他；"
                .to_string()
                + "没什么值得说的就只说一句轻松的闲话。"
        }
        _ => {
            "用户点了「主动反应」。看一眼截图，用一两句话主动说点什么。".to_string()
        }
    }
}

/// 调度线程主体：`PROACTIVE_RUNNING` 为真就一直转，窗口关掉后自然退出。
pub(crate) fn proactive_worker() {
    let mut last_app: Vec<String> = Vec::new();
    let mut last_switch_at = 0u64;
    let mut last_fire_at = 0u64;
    let mut announced_idle = false;
    while PROACTIVE_RUNNING.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(3000));
        if !PROACTIVE_RUNNING.load(Ordering::SeqCst) {
            break;
        }
        // 功能关着就什么都不做（省得每 3 秒读一次配置以外的东西）。
        let enabled = load_config(&exe_root())
            .extra
            .get("proactive")
            .and_then(|value| value.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !enabled {
            announced_idle = false;
            continue;
        }
        // 全屏 / 游戏 / 演示 / 录制：直接跳过，连状态都不记。
        if is_fullscreen_or_dnd() {
            continue;
        }
        let now = now_millis();
        let idle = system_idle_ms();
        let cooldown = proactive_cooldown_ms();
        // `[SKIP]` 退避期内一律不打扰（2m → 4m → 8m）。
        let cooled = now.saturating_sub(last_fire_at) >= cooldown && !skip_backoff_active(now);

        // 「刚回来」：空闲跨过 15 分钟门槛，并且这一轮只报一次。
        if idle >= PROACTIVE_IDLE_RETURN_MS {
            if !announced_idle {
                announced_idle = true;
                if cooled {
                    record_pet_event(PetEvent::idle_threshold(now, idle));
                    if stash_pending_delta() {
                        last_fire_at = now;
                        notify_window(WM_PET_PROACTIVE_TICK, 1);
                    }
                }
            }
            continue;
        }
        announced_idle = false;
        // 正在连着敲 / 动鼠标：不打扰。
        if idle < PROACTIVE_TYPING_BURST_MS {
            continue;
        }

        let (process, title) = foreground_app();
        let app = format!("{process}\u{1}{title}");
        if last_app.as_slice() == [app.as_str()] {
            continue;
        }
        // 自己（桌宠 / 控制台 / 主窗）不算「换了应用」。
        let lower = process.to_ascii_lowercase();
        let is_self = lower.is_empty()
            || lower.contains("lunac")
            || lower.contains("msedgewebview2")
            || lower.contains("agent.exe");
        last_app = vec![app];
        if is_self {
            continue;
        }
        // 去抖：Alt-Tab 连按只算一次切换。
        if now.saturating_sub(last_switch_at) < PROACTIVE_SWITCH_DEBOUNCE_MS {
            continue;
        }
        last_switch_at = now;
        // 入本地环（纯内存、0 LLM 消耗）；是否有实质变化交给显著度门控。
        record_pet_event(PetEvent::app_switch(now, &process, &title));
        if !cooled {
            continue;
        }
        // 显著度门控：无实质变化 ⇒ 本地合并丢弃，不发请求。
        if !stash_pending_delta() {
            continue;
        }
        last_fire_at = now;
        notify_window(WM_PET_PROACTIVE_TICK, 0);
    }
}

/// 起调度线程（窗口打开时调用一次；已经在跑就不重复起）。
pub(crate) fn start_proactive_worker() {
    if PROACTIVE_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Ok(mut slot) = PROACTIVE_COOLDOWN_MS.lock() {
        if *slot == 0 {
            *slot = PROACTIVE_BASE_COOLDOWN_MS;
        }
    }
    std::thread::spawn(proactive_worker);
}

/// 停调度线程（窗口关掉时调用；线程会在下一次醒来时自己退出）。
pub(crate) fn stop_proactive_worker() {
    PROACTIVE_RUNNING.store(false, Ordering::SeqCst);
}

