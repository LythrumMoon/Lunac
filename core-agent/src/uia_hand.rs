// ── uia_hand（CMD-093，Stage 4B：Windows UI Automation L2 semantic hand）───────
//
// 为什么要有它：Stage 4 的「手」不能只有「截图 + 盲点坐标」这一条路。桌面应用
// （原生 Win32 / Qt / 部分 WPF）的可操作语义就在 UIA 树里：窗口标题、类名、控件
// 边界与可见/可用状态，全都能用 `user32.dll` 的枚举 API 直接读到 —— 零新 crate、
// 零 PowerShell 进程开销。本模块只做 **ReadOnly** 的枚举 / 快照，以及唯一一个
// **ReversibleWrite** 的聚焦动作；不注入输入、不点按钮。
//
// 三件观察动作（`list_windows` / `inspect_controls` / `snapshot`）是只读的，
// 自动放行；`focus_window` 只改前台窗口（可逆），走审批，并在前后各取一次快照
// 计算 `PostStateDelta`。连续两次「零变化」由 `DeltaTracker` 给出短路提示，
// 防止模型在焦点被抢 / 被遮挡时盲目连点。
//
// 平台：Windows 用原始 `extern "system"` FFI 直连 `user32.dll`（`#[cfg(windows)]`）；
// 其它平台返回空列表 / 错误，保证 `cargo check` 仍可跨平台编译。

use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};

use crate::tools::Ctx;

/// 一个动作的副作用等级。审批 / 只读档判定都从它出发。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectClass {
    /// 只读：不改本机状态，与 `Read` 同级，自动放行。
    ReadOnly,
    /// 可逆写入：改了状态，但能被下一次操作撤回（例如切换前台窗口）。
    ReversibleWrite,
    /// 不可逆外部副作用：提交 / 删除 / 外发等，无法撤回（本工具的未知 action 按此兜底）。
    IrreversibleExternal,
}

impl EffectClass {
    /// 稳定的字符串形态（写进工具结果 / 日志，便于宿主对账）。
    pub fn as_str(self) -> &'static str {
        match self {
            EffectClass::ReadOnly => "read_only",
            EffectClass::ReversibleWrite => "reversible_write",
            EffectClass::IrreversibleExternal => "irreversible_external",
        }
    }

    /// 是否只读（`DesktopUi` 的审批判定用它，避免工具层再抄一遍 action 表）。
    pub fn is_read_only(self) -> bool {
        matches!(self, EffectClass::ReadOnly)
    }
}

/// 「手」的层级：先走协议，不行再退回 UIA / CDP / 视觉。
///
/// 本模块实现的是 `Uia` 这一层；其余变体是 Stage 4 的路线图枚举，保留在同一处
/// 真相源里，供上层策略（以及测试）引用。
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandTier {
    /// 应用自己的 API / 协议（最稳、最省）。
    Protocol,
    /// Windows UI Automation / Win32 窗口树。
    Uia,
    /// Chrome DevTools Protocol（浏览器内部）。
    Cdp,
    /// 截图 + 视觉定位（最后手段）。
    Vision,
}

impl HandTier {
    /// 本模块就是 UIA 这一层。
    pub fn as_str(self) -> &'static str {
        match self {
            HandTier::Protocol => "protocol",
            HandTier::Uia => "uia",
            HandTier::Cdp => "cdp",
            HandTier::Vision => "vision",
        }
    }
}

/// 窗口矩形（屏幕物理像素；`x` / `y` 可为负 —— 副屏在主屏左侧时）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// 一个顶层窗口的摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowSummary {
    pub hwnd: isize,
    pub title: String,
    pub class_name: String,
    pub pid: u32,
    pub visible: bool,
    pub bounds: Bounds,
}

impl WindowSummary {
    fn to_json(&self) -> Value {
        json!({
            "hwnd": self.hwnd,
            "title": self.title,
            "class_name": self.class_name,
            "pid": self.pid,
            "visible": self.visible,
            "bounds": {
                "x": self.bounds.x,
                "y": self.bounds.y,
                "width": self.bounds.width,
                "height": self.bounds.height,
            },
        })
    }
}

/// 一个子控件的摘要（类名 / 文本 / 边界 / 可用与可见状态）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlNode {
    pub hwnd: isize,
    pub class_name: String,
    pub text: String,
    pub bounds: Bounds,
    pub enabled: bool,
    pub visible: bool,
}

impl ControlNode {
    fn to_json(&self) -> Value {
        json!({
            "hwnd": self.hwnd,
            "class_name": self.class_name,
            "text": self.text,
            "bounds": {
                "x": self.bounds.x,
                "y": self.bounds.y,
                "width": self.bounds.width,
                "height": self.bounds.height,
            },
            "enabled": self.enabled,
            "visible": self.visible,
        })
    }
}

/// 桌面的一帧轻量快照（只含判断「状态变没变」所需的字段）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiSnapshot {
    pub foreground_hwnd: isize,
    pub foreground_title: String,
    pub window_count: usize,
    pub timestamp_ms: u64,
}

/// 一次动作前后的状态差。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PostStateDelta {
    pub foreground_changed: bool,
    pub title_changed: bool,
    pub window_count_delta: i64,
    pub changed: bool,
}

impl PostStateDelta {
    fn to_json(&self) -> Value {
        json!({
            "foreground_changed": self.foreground_changed,
            "title_changed": self.title_changed,
            "window_count_delta": self.window_count_delta,
            "changed": self.changed,
        })
    }
}

/// 连续零变化达到这个次数时给出短路提示。
pub const ZERO_DELTA_STREAK_LIMIT: u32 = 2;

/// 连续 2 次桌面操作后窗口状态零变化时的提示文案。
pub const ZERO_DELTA_HINT: &str =
    "[hand] 连续 2 次桌面操作后窗口状态零变化，请检查焦点/遮挡或切换策略，勿盲目连点。";

/// Observe-After-Act：记录「动过之后状态有没有变」。
#[derive(Debug, Clone, Default)]
pub struct DeltaTracker {
    consecutive_zero_deltas: u32,
}

impl DeltaTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前连续零变化次数。
    pub fn zero_streak(&self) -> u32 {
        self.consecutive_zero_deltas
    }

    /// 记录一次动作的 delta。
    ///
    /// · 有变化 ⇒ 计数清零、不提示；
    /// · 零变化第 1 次 ⇒ 静默（偶发的焦点切换延迟很常见）；
    /// · 零变化第 2 次及以后 ⇒ 返回短路提示，叫模型换策略。
    pub fn record(&mut self, delta: &PostStateDelta) -> Option<&'static str> {
        if delta.changed {
            self.consecutive_zero_deltas = 0;
            return None;
        }
        self.consecutive_zero_deltas = self.consecutive_zero_deltas.saturating_add(1);
        if self.consecutive_zero_deltas >= ZERO_DELTA_STREAK_LIMIT {
            Some(ZERO_DELTA_HINT)
        } else {
            None
        }
    }
}

/// `DesktopUi` 每个 action 的副作用分类（未知 action 按最坏情况兜底）。
pub fn action_effect(action: &str) -> EffectClass {
    match action {
        "list_windows" | "inspect_controls" | "snapshot" => EffectClass::ReadOnly,
        "focus_window" => EffectClass::ReversibleWrite,
        _ => EffectClass::IrreversibleExternal,
    }
}

/// 计算前后两帧快照的差异。
pub fn compute_delta(before: &UiSnapshot, after: &UiSnapshot) -> PostStateDelta {
    let foreground_changed = before.foreground_hwnd != after.foreground_hwnd;
    let title_changed = before.foreground_title != after.foreground_title;
    let window_count_delta = after.window_count as i64 - before.window_count as i64;
    PostStateDelta {
        foreground_changed,
        title_changed,
        window_count_delta,
        changed: foreground_changed || title_changed || window_count_delta != 0,
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 枚举顶层窗口（只读）。
///
/// `filter` 同时匹配标题与类名（不区分大小写）；`limit` 是硬上限。
pub fn list_windows(filter: Option<&str>, limit: usize) -> Vec<WindowSummary> {
    #[cfg(windows)]
    {
        native::list_windows(filter, limit)
    }
    #[cfg(not(windows))]
    {
        let _ = (filter, limit);
        Vec::new()
    }
}

/// 枚举某个窗口的子控件（只读）。
pub fn inspect_window_controls(hwnd: isize, limit: usize) -> Vec<ControlNode> {
    #[cfg(windows)]
    {
        native::inspect_window_controls(hwnd, limit)
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, limit);
        Vec::new()
    }
}

/// 抓一帧与「变没变」相关的桌面快照（只读）。
pub fn capture_ui_snapshot() -> UiSnapshot {
    #[cfg(windows)]
    {
        native::capture_ui_snapshot()
    }
    #[cfg(not(windows))]
    {
        UiSnapshot::default()
    }
}

/// 把窗口切到前台（可逆写入），返回动作前后的状态差。
pub fn focus_window(hwnd: isize) -> Result<PostStateDelta, String> {
    if hwnd <= 0 {
        return Err(format!("invalid hwnd: {hwnd}"));
    }
    #[cfg(windows)]
    {
        native::focus_window(hwnd)
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        Err("DesktopUi focus_window is implemented on Windows only".into())
    }
}

/// 连续零变化计数（进程级；只在 `focus_window` 这条写路径上累加）。
fn tracker() -> &'static Mutex<DeltaTracker> {
    static TRACKER: OnceLock<Mutex<DeltaTracker>> = OnceLock::new();
    TRACKER.get_or_init(|| Mutex::new(DeltaTracker::new()))
}

fn limit_from(input: &Value, default: usize) -> usize {
    input
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| n.clamp(1, 500) as usize)
        .unwrap_or(default)
}

fn hwnd_from(input: &Value) -> Result<isize, String> {
    let raw = input
        .get("hwnd")
        .and_then(Value::as_i64)
        .ok_or_else(|| "hwnd is required (integer, > 0)".to_string())?;
    if raw <= 0 {
        return Err(format!("invalid hwnd: {raw}"));
    }
    Ok(raw as isize)
}

/// `DesktopUi` 工具入口。
pub fn run(_ctx: &Ctx, input: &Value) -> Result<String, String> {
    let action = input.get("action").and_then(Value::as_str).unwrap_or("");
    let effect = action_effect(action);
    let report = match action {
        "list_windows" => {
            let filter = input
                .get("filter")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let windows = list_windows(filter, limit_from(input, 100));
            json!({
                "action": action,
                "tier": HandTier::Uia.as_str(),
                "effect": effect.as_str(),
                "count": windows.len(),
                "windows": windows.iter().map(WindowSummary::to_json).collect::<Vec<_>>(),
            })
        }
        "inspect_controls" => {
            let hwnd = hwnd_from(input)?;
            let controls = inspect_window_controls(hwnd, limit_from(input, 200));
            json!({
                "action": action,
                "tier": HandTier::Uia.as_str(),
                "effect": effect.as_str(),
                "hwnd": hwnd,
                "count": controls.len(),
                "controls": controls.iter().map(ControlNode::to_json).collect::<Vec<_>>(),
            })
        }
        "snapshot" => {
            let snap = capture_ui_snapshot();
            json!({
                "action": action,
                "tier": HandTier::Uia.as_str(),
                "effect": effect.as_str(),
                "foreground_hwnd": snap.foreground_hwnd,
                "foreground_title": snap.foreground_title,
                "window_count": snap.window_count,
                "timestamp_ms": snap.timestamp_ms,
            })
        }
        "focus_window" => {
            let hwnd = hwnd_from(input)?;
            let delta = focus_window(hwnd)?;
            let (hint, streak) = {
                let mut guard = tracker()
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let hint = guard.record(&delta);
                (hint, guard.zero_streak())
            };
            json!({
                "action": action,
                "tier": HandTier::Uia.as_str(),
                "effect": effect.as_str(),
                "hwnd": hwnd,
                "delta": delta.to_json(),
                "consecutive_zero_deltas": streak,
                "hint": hint,
            })
        }
        other => {
            return Err(format!(
                "Unknown DesktopUi action: {other:?} (expected list_windows / inspect_controls / \
                 snapshot / focus_window)"
            ))
        }
    };
    serde_json::to_string_pretty(&report).map_err(|e| format!("结果序列化失败：{e}"))
}

// ── Windows 原生实现（零新 crate：直接链 `user32.dll`）────────────────────
#[cfg(windows)]
mod native {
    use super::{Bounds, ControlNode, PostStateDelta, UiSnapshot, WindowSummary};

    type Hwnd = isize;
    type Bool = i32;
    type Lparam = isize;
    type WndEnumProc = Option<unsafe extern "system" fn(Hwnd, Lparam) -> Bool>;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(callback: WndEnumProc, lparam: Lparam) -> Bool;
        fn EnumChildWindows(parent: Hwnd, callback: WndEnumProc, lparam: Lparam) -> Bool;
        fn IsWindowVisible(hwnd: Hwnd) -> Bool;
        fn IsWindowEnabled(hwnd: Hwnd) -> Bool;
        fn GetWindowTextW(hwnd: Hwnd, buffer: *mut u16, max_count: i32) -> i32;
        fn GetClassNameW(hwnd: Hwnd, buffer: *mut u16, max_count: i32) -> i32;
        fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
        fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> Bool;
        fn GetForegroundWindow() -> Hwnd;
        fn SetForegroundWindow(hwnd: Hwnd) -> Bool;
    }

    const TEXT_CAP: usize = 512;

    unsafe fn window_text(hwnd: Hwnd) -> String {
        let mut buf = [0u16; TEXT_CAP];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), TEXT_CAP as i32);
        if len <= 0 {
            return String::new();
        }
        let len = (len as usize).min(TEXT_CAP);
        String::from_utf16_lossy(&buf[..len])
    }

    unsafe fn class_name(hwnd: Hwnd) -> String {
        let mut buf = [0u16; TEXT_CAP];
        let len = GetClassNameW(hwnd, buf.as_mut_ptr(), TEXT_CAP as i32);
        if len <= 0 {
            return String::new();
        }
        let len = (len as usize).min(TEXT_CAP);
        String::from_utf16_lossy(&buf[..len])
    }

    unsafe fn bounds(hwnd: Hwnd) -> Bounds {
        let mut rect = Rect::default();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return Bounds::default();
        }
        Bounds {
            x: rect.left,
            y: rect.top,
            width: (rect.right - rect.left).max(0),
            height: (rect.bottom - rect.top).max(0),
        }
    }

    unsafe fn summarize(hwnd: Hwnd) -> Option<WindowSummary> {
        let visible = IsWindowVisible(hwnd) != 0;
        let title = window_text(hwnd);
        // 隐藏且无标题的顶层窗口是 shell / IME 的噪音，不进结果。
        if title.is_empty() && !visible {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        Some(WindowSummary {
            hwnd,
            title,
            class_name: class_name(hwnd),
            pid,
            visible,
            bounds: bounds(hwnd),
        })
    }

    struct ListCtx {
        filter: Option<String>,
        limit: usize,
        out: Vec<WindowSummary>,
    }

    unsafe extern "system" fn list_proc(hwnd: Hwnd, lparam: Lparam) -> Bool {
        let ctx = &mut *(lparam as *mut ListCtx);
        if ctx.out.len() >= ctx.limit {
            return 0;
        }
        if let Some(summary) = summarize(hwnd) {
            let keep = match ctx.filter.as_deref() {
                None => true,
                Some(needle) => {
                    summary.title.to_lowercase().contains(needle)
                        || summary.class_name.to_lowercase().contains(needle)
                }
            };
            if keep {
                ctx.out.push(summary);
                if ctx.out.len() >= ctx.limit {
                    return 0;
                }
            }
        }
        1
    }

    pub fn list_windows(filter: Option<&str>, limit: usize) -> Vec<WindowSummary> {
        if limit == 0 {
            return Vec::new();
        }
        let mut ctx = ListCtx {
            filter: filter
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_lowercase),
            limit,
            out: Vec::new(),
        };
        unsafe {
            EnumWindows(Some(list_proc), &mut ctx as *mut ListCtx as Lparam);
        }
        ctx.out
    }

    struct ChildCtx {
        limit: usize,
        out: Vec<ControlNode>,
    }

    unsafe extern "system" fn child_proc(hwnd: Hwnd, lparam: Lparam) -> Bool {
        let ctx = &mut *(lparam as *mut ChildCtx);
        if ctx.out.len() >= ctx.limit {
            return 0;
        }
        ctx.out.push(ControlNode {
            hwnd,
            class_name: class_name(hwnd),
            text: window_text(hwnd),
            bounds: bounds(hwnd),
            enabled: IsWindowEnabled(hwnd) != 0,
            visible: IsWindowVisible(hwnd) != 0,
        });
        if ctx.out.len() >= ctx.limit {
            return 0;
        }
        1
    }

    pub fn inspect_window_controls(hwnd: Hwnd, limit: usize) -> Vec<ControlNode> {
        if hwnd <= 0 || limit == 0 {
            return Vec::new();
        }
        let mut ctx = ChildCtx {
            limit,
            out: Vec::new(),
        };
        unsafe {
            EnumChildWindows(hwnd, Some(child_proc), &mut ctx as *mut ChildCtx as Lparam);
        }
        ctx.out
    }

    pub fn capture_ui_snapshot() -> UiSnapshot {
        // 顶层窗口列表只跑一遍：可见窗口数 + 前台窗口标题都从这里取。
        let windows = list_windows(None, 10_000);
        let window_count = windows.iter().filter(|w| w.visible).count();
        let foreground_hwnd = unsafe { GetForegroundWindow() };
        let foreground_title = if foreground_hwnd > 0 {
            unsafe { window_text(foreground_hwnd) }
        } else {
            String::new()
        };
        UiSnapshot {
            foreground_hwnd,
            foreground_title,
            window_count,
            timestamp_ms: super::now_ms(),
        }
    }

    pub fn focus_window(hwnd: Hwnd) -> Result<PostStateDelta, String> {
        let before = capture_ui_snapshot();
        let ok = unsafe { SetForegroundWindow(hwnd) } != 0;
        let after = capture_ui_snapshot();
        let delta = super::compute_delta(&before, &after);
        if !ok && !delta.foreground_changed {
            return Err(format!(
                "SetForegroundWindow({hwnd}) was refused by Windows (foreground lock) and the \
                 foreground window did not change"
            ));
        }
        Ok(delta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn snapshot(hwnd: isize, title: &str, count: usize) -> UiSnapshot {
        UiSnapshot {
            foreground_hwnd: hwnd,
            foreground_title: title.to_string(),
            window_count: count,
            timestamp_ms: 1,
        }
    }

    /// `DesktopUi` 的四个 action 各自落在正确的副作用等级上；未知 action 从严。
    #[test]
    fn effect_class_classifies_each_desktop_ui_action() {
        assert_eq!(action_effect("list_windows"), EffectClass::ReadOnly);
        assert_eq!(action_effect("inspect_controls"), EffectClass::ReadOnly);
        assert_eq!(action_effect("snapshot"), EffectClass::ReadOnly);
        assert_eq!(action_effect("focus_window"), EffectClass::ReversibleWrite);
        assert_eq!(
            action_effect("click_something"),
            EffectClass::IrreversibleExternal
        );
        assert!(EffectClass::ReadOnly.is_read_only());
        assert!(!EffectClass::ReversibleWrite.is_read_only());
        assert!(!EffectClass::IrreversibleExternal.is_read_only());
        assert_eq!(HandTier::Uia.as_str(), "uia");

        // 工具层的逐 action 审批判据必须与本表的只读口径一致。
        for read in ["list_windows", "inspect_controls", "snapshot"] {
            assert!(
                crate::tools::desktop_ui_read_only_action("DesktopUi", &json!({ "action": read })),
                "{read} 必须免审批"
            );
        }
        assert!(!crate::tools::desktop_ui_read_only_action(
            "DesktopUi",
            &json!({ "action": "focus_window" })
        ));
        assert!(!crate::tools::desktop_ui_read_only_action(
            "DesktopUi",
            &json!({})
        ));
        assert!(!crate::tools::desktop_ui_read_only_action(
            "Screenshot",
            &json!({ "action": "snapshot" })
        ));
        assert!(
            crate::tools::needs_approval("DesktopUi"),
            "DesktopUi 名字级要问（focus_window 靠它走卡）"
        );
    }

    /// `compute_delta`：前台 / 标题 / 窗口数任一变化都算「动过了」；全同 ⇒ 零 delta。
    #[test]
    fn compute_delta_detects_foreground_title_and_count_changes() {
        let before = snapshot(10, "Editor", 4);

        let zero = compute_delta(&before, &snapshot(10, "Editor", 4));
        assert!(!zero.changed);
        assert!(!zero.foreground_changed && !zero.title_changed);
        assert_eq!(zero.window_count_delta, 0);

        let fg = compute_delta(&before, &snapshot(11, "Editor", 4));
        assert!(fg.changed && fg.foreground_changed && !fg.title_changed);

        let title = compute_delta(&before, &snapshot(10, "Editor *", 4));
        assert!(title.changed && title.title_changed && !title.foreground_changed);

        let count = compute_delta(&before, &snapshot(10, "Editor", 6));
        assert!(count.changed && !count.foreground_changed && !count.title_changed);
        assert_eq!(count.window_count_delta, 2);
    }

    /// `DeltaTracker`：第 1 次零变化静默，第 2 次触发短路提示，任何真实变化都清零。
    #[test]
    fn delta_tracker_short_circuits_after_two_zero_deltas_and_resets_on_change() {
        let zero = PostStateDelta::default();
        let mut tracker = DeltaTracker::new();

        assert_eq!(tracker.record(&zero), None, "第 1 次零变化必须静默");
        assert_eq!(tracker.zero_streak(), 1);
        assert_eq!(
            tracker.record(&zero),
            Some(ZERO_DELTA_HINT),
            "连续第 2 次零变化必须触发短路提示"
        );
        assert_eq!(tracker.zero_streak(), 2);

        let changed = PostStateDelta {
            foreground_changed: true,
            title_changed: false,
            window_count_delta: 0,
            changed: true,
        };
        assert_eq!(tracker.record(&changed), None, "真实变化不提示");
        assert_eq!(tracker.zero_streak(), 0, "真实变化必须把连击清零");

        assert_eq!(tracker.record(&zero), None, "清零后重新从第 1 次静默开始");
    }

    /// Windows 冒烟：真实枚举顶层窗口，必须正常返回、不 panic；
    #[cfg(windows)]
    #[test]
    fn list_windows_smoke_on_windows() {
        let windows = list_windows(None, 50);
        assert!(windows.len() <= 50);
        assert!(
            windows.iter().all(|w| w.hwnd > 0),
            "枚举出的窗口句柄必须为正"
        );
        let snap = capture_ui_snapshot();
        assert!(snap.timestamp_ms > 0, "快照必须带真实时间戳");
        assert!(snap.window_count <= 10_000);
        // 过滤路径同样不能 panic（命中与否都允许）。
        let _ = list_windows(Some("__cmd093_no_such_window__"), 10);
    }

    /// 无效句柄必须干净报错，而不是把 0 交给 Win32。
    #[test]
    fn focus_window_rejects_invalid_hwnd() {
        assert!(focus_window(0).is_err());
        assert!(focus_window(-5).is_err());
    }

    /// Slice U1-B：统一的 12 颗原语顶层面 —— `DesktopUi` 永不在顶层（只能经
    /// `ToolGateway(op="search" | "help" | "call")` 按需到达），而且这三档一致。
    #[test]
    fn coding_core_excludes_desktop_ui_desktop_full_includes_it() {
        use crate::harness::{ToolProfile, UNIFIED_CORE_TOOL_NAMES};

        assert_eq!(
            UNIFIED_CORE_TOOL_NAMES.len(),
            12,
            "顶层必须恰好是 12 颗统一原语"
        );
        for profile in [
            ToolProfile::CodingCore,
            ToolProfile::CleanCore,
            ToolProfile::GuidedCore,
            ToolProfile::DesktopFull,
        ] {
            assert!(
                !profile.allows("DesktopUi"),
                "{profile:?} 不得把 DesktopUi 放上顶层"
            );
        }

        let all = crate::tools::defs(&[]);
        assert!(
            crate::tools::names(&all).iter().any(|n| n == "DesktopUi"),
            "DesktopUi 必须注册进内置工具表（ToolGateway 才能找到它）"
        );
        assert!(
            crate::tools::tool_gateway_help("DesktopUi").is_some(),
            "DesktopUi 必须能通过 ToolGateway(op=help) 读到 schema"
        );

        for profile in [ToolProfile::CleanCore, ToolProfile::GuidedCore, ToolProfile::DesktopFull] {
            let mut filtered = all.clone();
            profile.retain(&mut filtered);
            let names = crate::tools::names(&filtered);
            assert!(
                !names.iter().any(|n| n == "DesktopUi"),
                "{profile:?} 不得暴露 DesktopUi"
            );
            assert!(
                names.iter().all(|n| UNIFIED_CORE_TOOL_NAMES.contains(&n.as_str())),
                "{profile:?} 过滤后只能剩 12 颗核心原语：{names:?}"
            );
        }
    }
}
