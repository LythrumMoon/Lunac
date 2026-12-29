//! 桌宠活体主动反应感知引擎（Slice B1）。
//!
//! 五条硬口径：
//!   1. 桌宠隐藏 / 主动反应关闭 ⇒ 后台线程只做 `sleep`，0% CPU、0 次抓屏；
//!   2. 隐私窗口 / 空闲 > 8s ⇒ 0 次抓屏（绝不置勿扰度）；全屏应用只在用户开着
//!      「专注勿扰」开关时才拉满勿扰度并拦下主动搭话（Slice S1a）；
//!   3. 绝不定时轮询抓屏：只在真实行为转折点（连续活跃转入停顿 ≥ 2.5s，或
//!      前台窗口切换后稳定 ≥ 1.5s）且每分钟 `BitBlt` 配额（4 次）未用尽时，
//!      才采一帧 64×36 缩略灰度喂给 `screen_diff::diff_luma_frames`；
//!   4. 行为状态板是固定 64 条环形缓冲，纯内存、0 磁盘 I/O；
//!   5. 双轨输出：0 Token 视线轻瞥（`Glance`）与跨阈值主动搭话（`Proactive`）。
//!
//! 判定逻辑全部落在 `PerceptionEngine::step` 上（纯函数、带 `now_secs` 参数），
//! 单测各建各的实例，不碰进程级单例。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::screen_diff::NormalizedRect;

/// 行为状态板容量（固定 64 条环形缓冲，纯内存）。
pub const BOARD_CAPACITY: usize = 64;
/// 低于这个空闲毫秒数 = 用户正在连续操作。
pub const ACTIVE_IDLE_MS: u64 = 1_500;
/// 高于这个空闲毫秒数 = 彻底空闲（深度静默，勿扰拉满）。
pub const IDLE_SILENCE_MS: u64 = 8_000;
/// 停顿判定下限（毫秒）。
pub const PAUSE_MIN_IDLE_MS: u64 = 2_500;
/// 停顿判定上限（毫秒）。
pub const PAUSE_MAX_IDLE_MS: u64 = 12_000;
/// 连续活跃多少拍才算「专注了一阵」。
const ACTIVE_STREAK_FOR_FOCUS: u32 = 2;
/// 画面变化占比阈值：达到它且带脏区 ⇒ 提升好奇。
pub const HIGH_DIFF_RATIO: f32 = 0.08;
/// 视线轻瞥最小间隔（秒）。
pub const GLANCE_MIN_GAP_SECS: u64 = 25;
/// 超过这个勿扰度就不再轻瞥。
pub const GLANCE_DND_CEILING: f32 = 0.75;
/// 关心度阈值：跨过它触发主动搭话。
pub const CARE_THRESHOLD: f32 = 0.72;
/// 好奇度阈值：跨过它触发主动搭话。
pub const CURIOSITY_THRESHOLD: f32 = 0.78;
/// 主动搭话的勿扰上限：达到就不开口。
pub const PROACTIVE_DND_CEILING: f32 = 0.5;
/// 两次感知主动搭话之间的最小间隔（秒）。
pub const PROACTIVE_MIN_GAP_SECS: u64 = 60;
/// 窗口切换频次的统计窗口（秒）与「频次高」的条数门槛。
const SWITCH_WINDOW_SECS: u64 = 60;
const SWITCH_BURST_COUNT: usize = 3;
/// 每分钟抓屏配额。
const CAPTURE_BUDGET_PER_MIN: usize = 4;

/// 情感调制状态（三分量全部 clamp 在 `0.0..=1.0`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AffectState {
    /// 关心度：专注一阵之后停下来时抬头。
    pub care: f32,
    /// 好奇度：窗口乱切 / 画面大变时抬头。
    pub curiosity: f32,
    /// 勿扰度：只有「用户开着专注勿扰 + 全屏应用」才拉满；其余情形恒 0。
    pub dnd: f32,
}

impl Default for AffectState {
    fn default() -> Self {
        Self {
            care: 0.0,
            curiosity: 0.0,
            dnd: 0.0,
        }
    }
}

impl AffectState {
    /// 统一收敛到 `0.0..=1.0`（NaN 按 0 处理）。
    pub fn clamped(mut self) -> Self {
        self.care = clamp01(self.care);
        self.curiosity = clamp01(self.curiosity);
        self.dnd = clamp01(self.dnd);
        self
    }

    pub fn to_json(&self) -> Value {
        let state = self.clamped();
        json!({
            "care": state.care,
            "curiosity": state.curiosity,
            "dnd": state.dnd,
        })
    }
}

fn clamp01(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// 一次 0 Token 视线轻瞥目标（归一化屏幕坐标 `0.0..=1.0`）。
#[derive(Clone, Debug, PartialEq)]
pub struct GlanceCommand {
    pub x: f32,
    pub y: f32,
    pub reason: String,
    /// 产出时刻（unix 秒）。
    pub at: u64,
}

impl GlanceCommand {
    pub fn to_json(&self) -> Value {
        json!({
            "x": self.x,
            "y": self.y,
            "reason": self.reason,
            "at": self.at,
        })
    }
}

/// 行为状态板里的一拍样本。
#[derive(Clone, Debug, PartialEq)]
pub struct BehaviorSample {
    pub at_ms: u64,
    pub window_title: String,
    pub idle_ms: u64,
    pub is_fullscreen: bool,
    pub is_private: bool,
    pub diff_ratio: f32,
    pub dirty_roi: Option<NormalizedRect>,
}

impl Default for BehaviorSample {
    fn default() -> Self {
        Self {
            at_ms: 0,
            window_title: String::new(),
            idle_ms: 0,
            is_fullscreen: false,
            is_private: false,
            diff_ratio: 0.0,
            dirty_roi: None,
        }
    }
}

/// 双轨输出。
#[derive(Clone, Debug, PartialEq)]
pub enum PerceptionAction {
    None,
    /// 0 Token 视线轻瞥。
    Glance(GlanceCommand),
    /// 跨情感阈值的主动搭话（喂给 `pet_proactive::record_with_roi`）。
    Proactive {
        kind: String,
        summary: String,
        roi: Option<NormalizedRect>,
    },
}

/// 感知引擎（纯状态机；`step` 不碰任何系统 API）。
pub struct PerceptionEngine {
    board: VecDeque<BehaviorSample>,
    care: f32,
    curiosity: f32,
    dnd: f32,
    last_title: Option<String>,
    /// 连续活跃拍数（专注一阵的判据）。
    active_streak: u32,
    /// 最近窗口切换的时刻（秒），用于算切换频次。
    switch_times: VecDeque<u64>,
    last_glance_secs: Option<u64>,
    last_proactive_secs: Option<u64>,
}

impl Default for PerceptionEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl PerceptionEngine {
    pub fn new() -> Self {
        Self {
            board: VecDeque::new(),
            care: 0.0,
            curiosity: 0.0,
            dnd: 0.0,
            last_title: None,
            active_streak: 0,
            switch_times: VecDeque::new(),
            last_glance_secs: None,
            last_proactive_secs: None,
        }
    }

    /// 行为状态板当前条数（上限 `BOARD_CAPACITY`）。
    pub fn board_len(&self) -> usize {
        self.board.len()
    }

    /// 当前情感快照。
    pub fn affect(&self) -> AffectState {
        AffectState {
            care: self.care,
            curiosity: self.curiosity,
            dnd: self.dnd,
        }
        .clamped()
    }

    /// 推进一拍：记账 → 调情感 → 双轨输出。
    pub fn step(&mut self, sample: BehaviorSample, now_secs: u64) -> PerceptionAction {
        self.board.push_back(sample.clone());
        while self.board.len() > BOARD_CAPACITY {
            self.board.pop_front();
        }

        // 情绪衰减：不会无限累积。
        self.care *= 0.96;
        self.curiosity *= 0.96;
        self.dnd *= 0.90;

        // 窗口切换频次（只统计非空标题之间的真实切换）。
        if !sample.window_title.is_empty() {
            let switched = match &self.last_title {
                Some(prev) => prev != &sample.window_title,
                None => false,
            };
            if switched {
                self.curiosity += 0.22;
                self.switch_times.push_back(now_secs);
                while let Some(front) = self.switch_times.front() {
                    if now_secs.saturating_sub(*front) > SWITCH_WINDOW_SECS {
                        self.switch_times.pop_front();
                    } else {
                        break;
                    }
                }
                if self.switch_times.len() >= SWITCH_BURST_COUNT {
                    self.curiosity += 0.25;
                }
            }
            self.last_title = Some(sample.window_title.clone());
        }

        // Slice S1a：专注勿扰彻底解耦成纯用户开关，且只认全屏。
        //   · 开关关掉 ⇒ 勿扰恒 0，全屏也不再拦主动搭话；
        //   · 非全屏 ⇒ 勿扰立刻归 0（不再慢慢衰减卡住界面）；
        //   · 只有「开着专注勿扰 + 全屏应用」才把勿扰拉满。
        let focus_dnd = is_focus_dnd_enabled();
        self.dnd = if focus_dnd && sample.is_fullscreen {
            1.0
        } else {
            0.0
        };

        // 隐私窗口：安全底线，静默跳过 —— 但绝不伪装成「专注勿扰中」。
        if sample.is_private {
            self.active_streak = 0;
            self.finish();
            return PerceptionAction::None;
        }

        // 全屏（且用户开着专注勿扰）：不抓屏、不产出任何打扰。
        if focus_dnd && sample.is_fullscreen {
            self.active_streak = 0;
            self.finish();
            return PerceptionAction::None;
        }

        // 彻底空闲：静默不打扰（勿扰度保持 0，界面不显示「专注勿扰中」）。
        if sample.idle_ms >= IDLE_SILENCE_MS {
            self.active_streak = 0;
            self.finish();
            return PerceptionAction::None;
        }

        // 正在连续输入：只累计「专注拍数」，绝不累加勿扰度。
        if sample.idle_ms < ACTIVE_IDLE_MS {
            self.active_streak = self.active_streak.saturating_add(1);
            self.finish();
            return PerceptionAction::None;
        }

        // 专注转停顿：只在转折的这一拍提升关心度。
        if sample.idle_ms >= PAUSE_MIN_IDLE_MS
            && sample.idle_ms < PAUSE_MAX_IDLE_MS
            && self.active_streak >= ACTIVE_STREAK_FOR_FOCUS
        {
            self.care += 0.45;
            self.active_streak = 0;
        }

        // 画面大变且带脏区：提升好奇度。
        let diff_roi = sample.dirty_roi;
        if sample.diff_ratio >= HIGH_DIFF_RATIO && diff_roi.is_some() {
            self.curiosity += 0.30;
        }

        let affect = self.finish();

        // 主动搭话：跨情感阈值且勿扰足够低。
        let gap_ok = self
            .last_proactive_secs
            .map_or(true, |last| now_secs.saturating_sub(last) >= PROACTIVE_MIN_GAP_SECS);
        if affect.dnd < PROACTIVE_DND_CEILING
            && gap_ok
            && (affect.care >= CARE_THRESHOLD || affect.curiosity >= CURIOSITY_THRESHOLD)
        {
            let (summary, roi) = if affect.care >= CARE_THRESHOLD {
                ("看你刚忙了一阵停下来，要不要歇口气喝口水？", None)
            } else {
                ("屏幕一直在变，要不要我陪你盯着？", diff_roi)
            };
            self.last_proactive_secs = Some(now_secs);
            self.care *= 0.5;
            self.curiosity *= 0.5;
            return PerceptionAction::Proactive {
                kind: "idle".to_string(),
                summary: summary.to_string(),
                roi,
            };
        }

        // 视线轻瞥：距上次 ≥ 25s 且勿扰 < 0.75。
        let glance_gap_ok = self
            .last_glance_secs
            .map_or(true, |last| now_secs.saturating_sub(last) >= GLANCE_MIN_GAP_SECS);
        if affect.dnd < GLANCE_DND_CEILING && glance_gap_ok {
            let target = match diff_roi {
                Some(roi) => Some((
                    clamp01(roi.x + roi.width / 2.0),
                    clamp01(roi.y + roi.height / 2.0),
                    "局部变化",
                )),
                None if sample.diff_ratio < HIGH_DIFF_RATIO => Some((0.5, 0.5, "低波动")),
                None => None,
            };
            if let Some((x, y, reason)) = target {
                self.last_glance_secs = Some(now_secs);
                return PerceptionAction::Glance(GlanceCommand {
                    x,
                    y,
                    reason: reason.to_string(),
                    at: now_secs,
                });
            }
        }

        PerceptionAction::None
    }

    /// 收敛情感分量并返回快照。
    fn finish(&mut self) -> AffectState {
        self.care = clamp01(self.care);
        self.curiosity = clamp01(self.curiosity);
        self.dnd = clamp01(self.dnd);
        AffectState {
            care: self.care,
            curiosity: self.curiosity,
            dnd: self.dnd,
        }
    }
}

// ── 进程内单例控制器 ──────────────────────────────────────────────

/// 桌宠窗口当前是否可见（只有可见 + 主动反应开启才激活感知）。
static PET_VISIBLE: AtomicBool = AtomicBool::new(false);
/// 后台感知线程是否已经起过。
static WORKER_STARTED: AtomicBool = AtomicBool::new(false);
/// Slice S1a：用户是否开着「专注勿扰」开关（默认开，与用户配置 `proactive.dnd` 同源）。
static FOCUS_DND_ENABLED: AtomicBool = AtomicBool::new(true);

/// 同步「专注勿扰」开关：`false` 时感知引擎勿扰度恒为 `0.0`，全屏也不再拦截。
pub fn set_focus_dnd_enabled(on: bool) {
    FOCUS_DND_ENABLED.store(on, Ordering::SeqCst);
}

/// 当前「专注勿扰」开关状态（`step` 判定全屏勿扰 / 主动搭话拦截的唯一依据）。
pub fn is_focus_dnd_enabled() -> bool {
    FOCUS_DND_ENABLED.load(Ordering::SeqCst)
}

struct Runtime {
    engine: Mutex<PerceptionEngine>,
    pending_glance: Mutex<Option<GlanceCommand>>,
}

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        // 架构解耦切片 D1：桌宠主动搭话的勿扰闸门不再反查本模块（否则
        // `lunac-pet` 会反向依赖宿主），改成我们把探针注入给它。
        // `register_dnd_probe` 幂等（只认第一次），而探针只读本模块的情感快照，
        // 两侧没有任何循环调用。未注册前探针不生效 ⇒ 恒 `false`，
        // 与感知引擎默认勿扰度 `0.0` 同口径。
        lunac_pet::proactive::register_dnd_probe(|| affect_snapshot().dnd >= 0.9);
        Runtime {
            engine: Mutex::new(PerceptionEngine::new()),
            pending_glance: Mutex::new(None),
        }
    })
}

/// 设置桌宠可见性。只有 `visible && pet_proactive::is_enabled()` 时才激活感知循环；
/// 隐藏即刻进入深度休眠（后台线程只 `sleep`，不碰任何 GDI / 屏幕）。
pub fn set_pet_visible(visible: bool) {
    PET_VISIBLE.store(visible, Ordering::SeqCst);
    if visible && crate::pet_proactive::is_enabled() {
        ensure_started();
    }
}

/// 确保后台感知线程已启动（`BelowNormal` 优先级，空闲时只 `sleep`）。
pub fn ensure_started() {
    if WORKER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("lunac-pet-perception".to_string())
        .spawn(perception_loop);
    if spawned.is_err() {
        WORKER_STARTED.store(false, Ordering::SeqCst);
    }
}

/// 取走待处理的 0 Token 视线轻瞥目标。
pub fn take_pending_glance() -> Option<GlanceCommand> {
    let mut guard = match runtime().pending_glance.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.take()
}

/// 当前情感快照。
pub fn affect_snapshot() -> AffectState {
    let guard = match runtime().engine.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.affect()
}

/// 用户是否正在**打字**（距上次真实键盘输入的空闲毫秒数低于阈值）。
///
/// 只看真实键盘输入：鼠标移动 / 单纯点鼠标不算打字，否则用户一动鼠标看
/// 控制台就一直被当成「输入避让中」，主动反应永远被拦。非 Windows 平台恒为 `false`。
pub fn is_user_actively_typing(threshold_ms: u64) -> bool {
    match refresh_keyboard_activity_ms() {
        Some(idle) => idle < threshold_ms,
        None => false,
    }
}

/// 上次检测到真实键盘输入的 tick（`GetTickCount` 32 位毫秒口径，0 = 从未）。
#[cfg_attr(not(windows), allow(dead_code))]
static LAST_KEYBOARD_TICK: AtomicU64 = AtomicU64::new(0);
/// 上次采样到的鼠标坐标（`(x << 32) | y` 打包；`u64::MAX` = 尚未采到）。
#[cfg_attr(not(windows), allow(dead_code))]
static LAST_CURSOR_PACKED: AtomicU64 = AtomicU64::new(u64::MAX);
/// 上次采到的 `GetLastInputInfo().dwTime`（0 = 尚未初始化）。
#[cfg_attr(not(windows), allow(dead_code))]
static LAST_INPUT_DW: AtomicU32 = AtomicU32::new(0);

/// 一次键鼠采样（纯数据，便于单测）。
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, Default)]
struct InputSample {
    /// 当前 `GetTickCount()`（毫秒）。
    now_ms: u64,
    /// `GetLastInputInfo().dwTime`（0 = 读取失败）。
    input_dw: u32,
    /// 当前鼠标坐标（`None` = 读取失败）。
    cursor: Option<(i32, i32)>,
    /// 是否扫到了任意键盘虚拟键的按下（`GetAsyncKeyState` 高 / 低位）。
    key_pressed: bool,
}

/// 纯函数：推进「真实键盘活动」状态机。
///
/// 规则：
///   · 扫到键盘按键 ⇒ 键盘时间戳 = `now_ms`；
///   · `dwTime` 变了但鼠标坐标完全没动（且已初始化）⇒ 发生了键盘敲击，
///     键盘时间戳 = `dwTime`；
///   · 只是鼠标在动（`dwTime` 变了且坐标也变了）⇒ **绝不**更新键盘时间戳。
///
/// 返回 `(键盘 tick, 最新 dwTime, 最新鼠标坐标)`；键盘 tick 为 `0` 表示从未敲键。
#[cfg_attr(not(windows), allow(dead_code))]
fn observe_keyboard_activity(
    prev_keyboard_tick: u64,
    prev_input_dw: u32,
    prev_cursor: Option<(i32, i32)>,
    sample: InputSample,
) -> (u64, u32, Option<(i32, i32)>) {
    let mut tick = prev_keyboard_tick;
    if sample.key_pressed {
        tick = sample.now_ms;
    } else if sample.input_dw != 0
        && prev_input_dw != 0
        && sample.input_dw != prev_input_dw
        && sample.cursor.is_some()
        && sample.cursor == prev_cursor
    {
        tick = sample.input_dw as u64;
    }
    let dw = if sample.input_dw != 0 {
        sample.input_dw
    } else {
        prev_input_dw
    };
    let cursor = sample.cursor.or(prev_cursor);
    (tick, dw, cursor)
}

/// 纯函数：距上次键盘输入的毫秒数（`u32` 环绕安全，与 `GetTickCount` 同口径）。
#[cfg_attr(not(windows), allow(dead_code))]
fn keyboard_idle_ms(keyboard_tick: u64, now_ms: u64) -> Option<u64> {
    if keyboard_tick == 0 {
        None
    } else {
        Some((now_ms as u32).wrapping_sub(keyboard_tick as u32) as u64)
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn pack_cursor(cursor: (i32, i32)) -> u64 {
    ((cursor.0 as u32 as u64) << 32) | cursor.1 as u32 as u64
}

#[cfg_attr(not(windows), allow(dead_code))]
fn unpack_cursor(packed: u64) -> Option<(i32, i32)> {
    if packed == u64::MAX {
        None
    } else {
        Some(((packed >> 32) as u32 as i32, packed as u32 as i32))
    }
}

/// 采样一次真实键盘活动，返回距上次键盘输入的毫秒数（从未敲键 ⇒ `None`）。
#[cfg(windows)]
fn refresh_keyboard_activity_ms() -> Option<u64> {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct LastInputInfo {
        cbSize: u32,
        dwTime: u32,
    }
    #[repr(C)]
    #[allow(non_snake_case)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTickCount() -> u32;
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
        fn GetAsyncKeyState(vkey: i32) -> i16;
        fn GetCursorPos(point: *mut Point) -> i32;
    }

    // 只认键盘虚拟键：Backspace/Tab、Enter、Space、0-9/A-Z、小键盘、OEM 标点；
    // **严格排除**鼠标键 0x01..=0x06 与 Shift/Ctrl/Alt 等纯修饰键。
    const KEY_RANGES: [(i32, i32); 6] = [
        (0x08, 0x09),
        (0x0D, 0x0D),
        (0x20, 0x20),
        (0x30, 0x5A),
        (0x60, 0x6F),
        (0xBA, 0xDF),
    ];

    let now = unsafe { GetTickCount() } as u64;
    let mut key_pressed = false;
    'scan: for (start, end) in KEY_RANGES {
        for vk in start..=end {
            let state = unsafe { GetAsyncKeyState(vk) } as u16;
            if state & 0x8001 != 0 {
                key_pressed = true;
                break 'scan;
            }
        }
    }
    let mut info = LastInputInfo {
        cbSize: std::mem::size_of::<LastInputInfo>() as u32,
        dwTime: 0,
    };
    let input_dw = if unsafe { GetLastInputInfo(&mut info) } != 0 {
        info.dwTime
    } else {
        0
    };
    let mut point = Point { x: 0, y: 0 };
    let cursor = if unsafe { GetCursorPos(&mut point) } != 0 {
        Some((point.x, point.y))
    } else {
        None
    };

    let (tick, dw, cursor) = observe_keyboard_activity(
        LAST_KEYBOARD_TICK.load(Ordering::Relaxed),
        LAST_INPUT_DW.load(Ordering::Relaxed),
        unpack_cursor(LAST_CURSOR_PACKED.load(Ordering::Relaxed)),
        InputSample {
            now_ms: now,
            input_dw,
            cursor,
            key_pressed,
        },
    );
    LAST_KEYBOARD_TICK.store(tick, Ordering::Relaxed);
    LAST_INPUT_DW.store(dw, Ordering::Relaxed);
    if let Some(cursor) = cursor {
        LAST_CURSOR_PACKED.store(pack_cursor(cursor), Ordering::Relaxed);
    }
    keyboard_idle_ms(tick, now)
}

#[cfg(not(windows))]
fn refresh_keyboard_activity_ms() -> Option<u64> {
    None
}

// ── 平台感知（纯 Win32 FFI，零新 crate）─────────────────────────────
//
// 只用 `user32` / `gdi32`（+ std 已隐式链接的 kernel32 取 tick / 线程优先级），
// 不引入 `shell32`（全屏判定改走窗口矩形 vs 显示器矩形），也不新增任何 crate。

/// 前台窗口快照。
struct ForegroundInfo {
    title: String,
    hwnd: isize,
    is_fullscreen: bool,
    is_private: bool,
}

#[cfg(windows)]
fn last_input_idle_ms() -> Option<u64> {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct LastInputInfo {
        cbSize: u32,
        dwTime: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTickCount() -> u32;
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
    }
    let mut info = LastInputInfo {
        cbSize: std::mem::size_of::<LastInputInfo>() as u32,
        dwTime: 0,
    };
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return None;
    }
    let now = unsafe { GetTickCount() };
    Some(now.wrapping_sub(info.dwTime) as u64)
}

#[cfg(not(windows))]
fn last_input_idle_ms() -> Option<u64> {
    None
}

#[cfg(windows)]
fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

#[cfg(windows)]
fn foreground_info() -> ForegroundInfo {
    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    #[allow(non_snake_case)]
    struct MonitorInfo {
        cbSize: u32,
        rcMonitor: Rect,
        rcWork: Rect,
        dwFlags: u32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetForegroundWindow() -> isize;
        fn GetWindowTextW(hwnd: isize, buf: *mut u16, max: i32) -> i32;
        fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
        fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
        fn MonitorFromWindow(hwnd: isize, flags: u32) -> isize;
        fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn QueryFullProcessImageNameW(
            process: isize,
            flags: u32,
            buf: *mut u16,
            size: *mut u32,
        ) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }

    let empty = ForegroundInfo {
        title: String::new(),
        hwnd: 0,
        is_fullscreen: false,
        is_private: false,
    };
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd == 0 {
            return empty;
        }
        let mut title_buf = [0u16; 512];
        let len = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
        let title = if len > 0 {
            wide_to_string(&title_buf[..len as usize])
        } else {
            String::new()
        };

        // 进程名（隐私黑名单要看它）；拿不到就空串，判定仍看标题。
        let mut process = String::new();
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != 0 {
            let handle = OpenProcess(0x1000, 0, pid);
            if handle != 0 {
                let mut path_buf = [0u16; 512];
                let mut size = path_buf.len() as u32;
                if QueryFullProcessImageNameW(handle, 0, path_buf.as_mut_ptr(), &mut size) != 0 {
                    let full = wide_to_string(&path_buf[..size as usize]);
                    process = full.rsplit(['\\', '/']).next().unwrap_or("").to_string();
                }
                CloseHandle(handle);
            }
        }
        let is_private = crate::screen_diff::is_privacy_blocked_window(&process, &title).is_some();

        // 全屏：窗口矩形盖住整个显示器且没有标题栏（真全屏 / 无边框游戏）。
        let mut is_fullscreen = false;
        let mut rect = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd, &mut rect) != 0 {
            let monitor = MonitorFromWindow(hwnd, 2);
            let mut info = MonitorInfo {
                cbSize: std::mem::size_of::<MonitorInfo>() as u32,
                rcMonitor: Rect {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                rcWork: Rect {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                dwFlags: 0,
            };
            if monitor != 0 && GetMonitorInfoW(monitor, &mut info) != 0 {
                let covers = rect.left <= info.rcMonitor.left
                    && rect.top <= info.rcMonitor.top
                    && rect.right >= info.rcMonitor.right
                    && rect.bottom >= info.rcMonitor.bottom;
                let style = GetWindowLongW(hwnd, -16) as u32;
                let has_caption = (style & 0x00C0_0000) == 0x00C0_0000;
                is_fullscreen = covers && !has_caption;
            }
        }
        ForegroundInfo {
            title,
            hwnd,
            is_fullscreen,
            is_private,
        }
    }
}

#[cfg(not(windows))]
fn foreground_info() -> ForegroundInfo {
    ForegroundInfo {
        title: String::new(),
        hwnd: 0,
        is_fullscreen: false,
        is_private: false,
    }
}

/// 抓 1 帧 64×36 缩略灰度指纹（整屏 `StretchBlt` 到 64×36 兼容位图 → 逐格 BT.601）。
///
/// 只在真实的转折点被调用，且受每分钟 4 次的配额约束；失败返回 `None`。
#[cfg(windows)]
fn capture_luma_64x36() -> Option<[u8; crate::screen_diff::LUMA_CELLS]> {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct BitmapInfoHeader {
        biSize: u32,
        biWidth: i32,
        biHeight: i32,
        biPlanes: u16,
        biBitCount: u16,
        biCompression: u32,
        biSizeImage: u32,
        biXPelsPerMeter: i32,
        biYPelsPerMeter: i32,
        biClrUsed: u32,
        biClrImportant: u32,
    }
    #[repr(C)]
    struct BitmapInfo {
        header: BitmapInfoHeader,
        colors: [u32; 1],
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetDC(hwnd: isize) -> isize;
        fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
        fn GetSystemMetrics(index: i32) -> i32;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: isize) -> isize;
        fn CreateCompatibleBitmap(hdc: isize, w: i32, h: i32) -> isize;
        fn SelectObject(hdc: isize, obj: isize) -> isize;
        fn DeleteObject(obj: isize) -> i32;
        fn DeleteDC(hdc: isize) -> i32;
        fn SetStretchBltMode(hdc: isize, mode: i32) -> i32;
        #[allow(clippy::too_many_arguments)]
        fn StretchBlt(
            dst: isize,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            src: isize,
            sx: i32,
            sy: i32,
            sw: i32,
            sh: i32,
            rop: u32,
        ) -> i32;
        fn GetDIBits(
            hdc: isize,
            bitmap: isize,
            start: u32,
            lines: u32,
            bits: *mut std::ffi::c_void,
            info: *mut std::ffi::c_void,
            usage: u32,
        ) -> i32;
    }

    const SRCCOPY: u32 = 0x00CC_0020;
    const COLORONCOLOR: i32 = 3;
    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;
    const CELLS: usize = crate::screen_diff::LUMA_CELLS;
    const WIDTH: i32 = crate::screen_diff::LUMA_WIDTH as i32;
    const HEIGHT: i32 = crate::screen_diff::LUMA_HEIGHT as i32;

    unsafe {
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        if screen_w <= 0 || screen_h <= 0 {
            return None;
        }
        let screen = GetDC(0);
        if screen == 0 {
            return None;
        }
        let result = (|| -> Option<[u8; CELLS]> {
            let mem = CreateCompatibleDC(screen);
            if mem == 0 {
                return None;
            }
            let bitmap = CreateCompatibleBitmap(screen, WIDTH, HEIGHT);
            if bitmap == 0 {
                DeleteDC(mem);
                return None;
            }
            let previous = SelectObject(mem, bitmap);
            SetStretchBltMode(mem, COLORONCOLOR);
            let copied = StretchBlt(
                mem, 0, 0, WIDTH, HEIGHT, screen, 0, 0, screen_w, screen_h, SRCCOPY,
            );
            let mut info = BitmapInfo {
                header: BitmapInfoHeader {
                    biSize: std::mem::size_of::<BitmapInfoHeader>() as u32,
                    biWidth: WIDTH,
                    // 负高度 = 自顶向下扫描行。
                    biHeight: -HEIGHT,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: 0,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                colors: [0],
            };
            let mut pixels = [0u8; CELLS * 4];
            let lines = if copied != 0 {
                GetDIBits(
                    mem,
                    bitmap,
                    0,
                    HEIGHT as u32,
                    pixels.as_mut_ptr() as *mut std::ffi::c_void,
                    &mut info as *mut BitmapInfo as *mut std::ffi::c_void,
                    0,
                )
            } else {
                0
            };
            // 先解绑再删位图：位图还选在 DC 里时 DeleteObject 会失败。
            SelectObject(mem, previous);
            DeleteObject(bitmap);
            DeleteDC(mem);
            if copied == 0 || lines == 0 {
                return None;
            }
            // BGRA → RGBA（GDI 的 alpha 恒为 0，补成不透明）。
            let mut rgba = Vec::with_capacity(CELLS * 4);
            for pixel in pixels.chunks_exact(4) {
                rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
            }
            Some(crate::screen_diff::downsample_luma_64x36(
                &rgba,
                WIDTH as u32,
                HEIGHT as u32,
            ))
        })();
        ReleaseDC(0, screen);
        result
    }
}

#[cfg(not(windows))]
fn capture_luma_64x36() -> Option<[u8; crate::screen_diff::LUMA_CELLS]> {
    None
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 把当前线程降到 `BelowNormal`（后台感知绝不影响前台交互）。
fn lower_thread_priority() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentThread() -> *mut std::ffi::c_void;
            fn SetThreadPriority(thread: *mut std::ffi::c_void, priority: i32) -> i32;
        }
        const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
    }
}

/// 清理超过 1 分钟的抓屏时间戳，返回当前是否还有配额（每分钟 ≤ 4 次）。
fn has_capture_budget(times: &mut VecDeque<u64>, now_ms: u64) -> bool {
    while let Some(front) = times.front() {
        if now_ms.saturating_sub(*front) >= 60_000 {
            times.pop_front();
        } else {
            break;
        }
    }
    times.len() < CAPTURE_BUDGET_PER_MIN
}

/// 后台感知线程主体：每 1.5s 醒来一次，未激活时只睡（0% CPU / 0 次抓屏）。
fn perception_loop() {
    lower_thread_priority();
    let mut last_active = false;
    let mut pause_pending = false;
    let mut current_hwnd: isize = 0;
    let mut switch_at_ms: Option<u64> = None;
    let mut prev_frame: Option<[u8; crate::screen_diff::LUMA_CELLS]> = None;
    let mut capture_times: VecDeque<u64> = VecDeque::new();

    loop {
        std::thread::sleep(std::time::Duration::from_millis(1500));
        // 桌宠隐藏 / 主动反应关闭：深度休眠，不碰任何 GDI / 屏幕。
        if !PET_VISIBLE.load(Ordering::SeqCst) || !crate::pet_proactive::is_enabled() {
            last_active = false;
            pause_pending = false;
            switch_at_ms = None;
            continue;
        }
        let Some(idle_ms) = last_input_idle_ms() else {
            continue;
        };
        let info = foreground_info();
        let now_ms = unix_ms();
        let now_secs = now_ms / 1000;

        // 转折点一：连续活跃输入转为停顿（idle ≥ 2.5s）。
        if idle_ms < ACTIVE_IDLE_MS {
            last_active = true;
            pause_pending = false;
        } else if last_active {
            last_active = false;
            pause_pending = true;
        }
        let pause_turn = pause_pending && idle_ms >= PAUSE_MIN_IDLE_MS;
        if pause_turn {
            pause_pending = false;
        }

        // 转折点二：前台窗口切换后稳定 ≥ 1.5s。
        if info.hwnd != current_hwnd {
            current_hwnd = info.hwnd;
            switch_at_ms = Some(now_ms);
        }
        let switch_turn = match switch_at_ms {
            Some(at) if now_ms.saturating_sub(at) >= 1_500 => {
                switch_at_ms = None;
                true
            }
            _ => false,
        };

        // 采帧闸：转折点 + 空闲 < 8s + 非全屏 / 非隐私 + 每分钟 ≤ 4 次。
        let mut diff_ratio = 0.0f32;
        let mut dirty_roi = None;
        if (pause_turn || switch_turn)
            && idle_ms < IDLE_SILENCE_MS
            && !info.is_fullscreen
            && !info.is_private
            && has_capture_budget(&mut capture_times, now_ms)
        {
            if let Some(luma) = capture_luma_64x36() {
                capture_times.push_back(now_ms);
                if let Some(prev) = &prev_frame {
                    let diff = crate::screen_diff::diff_luma_frames(prev, &luma, 8);
                    diff_ratio = diff.changed_ratio;
                    dirty_roi = diff.dirty_roi;
                }
                prev_frame = Some(luma);
            }
        }

        let sample = BehaviorSample {
            at_ms: now_ms,
            window_title: info.title,
            idle_ms,
            is_fullscreen: info.is_fullscreen,
            is_private: info.is_private,
            diff_ratio,
            dirty_roi,
        };
        let action = {
            let mut engine = match runtime().engine.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            engine.step(sample, now_secs)
        };
        match action {
            PerceptionAction::None => {}
            PerceptionAction::Glance(command) => {
                if let Ok(mut slot) = runtime().pending_glance.lock() {
                    *slot = Some(command);
                }
            }
            PerceptionAction::Proactive { kind, summary, roi } => {
                let _ = crate::pet_proactive::record_with_roi(&kind, &summary, roi);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 判定口径：距上次真实键盘输入 `< threshold_ms` 才算「正在打字」（从未敲键恒 `false`）。
    fn is_typing_at(keyboard_tick: u64, now_ms: u64, threshold_ms: u64) -> bool {
        match keyboard_idle_ms(keyboard_tick, now_ms) {
            Some(idle) => idle < threshold_ms,
            None => false,
        }
    }

    fn sample(idle_ms: u64) -> BehaviorSample {
        BehaviorSample {
            idle_ms,
            ..BehaviorSample::default()
        }
    }

    fn roi_at() -> NormalizedRect {
        NormalizedRect {
            x: 0.25,
            y: 0.5,
            width: 0.25,
            height: 0.25,
        }
    }

    /// 专注勿扰开关是进程级静态量：相关用例串行跑，避免互相污染默认值。
    fn focus_dnd_guard() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|error| error.into_inner())
    }

    #[test]
    fn fullscreen_pins_dnd_while_privacy_and_idle_stay_silent_without_pinning() {
        let _guard = focus_dnd_guard();
        set_focus_dnd_enabled(true);
        let mut engine = PerceptionEngine::new();

        let mut fullscreen = sample(100);
        fullscreen.is_fullscreen = true;
        assert_eq!(engine.step(fullscreen, 100), PerceptionAction::None);
        assert!(
            engine.affect().dnd >= 0.999,
            "开着专注勿扰时全屏必须把勿扰拉满"
        );

        let mut normal = sample(1_000);
        normal.window_title = "editor".into();
        assert_eq!(engine.step(normal, 105), PerceptionAction::None);
        assert_eq!(engine.affect().dnd, 0.0, "非全屏必须立刻把勿扰归零");

        let mut privacy = sample(100);
        privacy.is_private = true;
        privacy.window_title = "1Password".into();
        assert_eq!(engine.step(privacy, 110), PerceptionAction::None);
        assert_eq!(
            engine.affect().dnd,
            0.0,
            "隐私窗口只静默跳过，绝不伪装成专注勿扰中"
        );

        let mut idle = sample(IDLE_SILENCE_MS + 1);
        idle.window_title = "editor".into();
        assert_eq!(engine.step(idle, 120), PerceptionAction::None);
        assert_eq!(engine.affect().dnd, 0.0, "彻底空闲也不该把勿扰拉满");

        let state = engine.affect();
        assert!((0.0..=1.0).contains(&state.care));
        assert!((0.0..=1.0).contains(&state.curiosity));
        assert!((0.0..=1.0).contains(&state.dnd));
    }

    #[test]
    fn focus_dnd_switch_off_never_pins_dnd_for_fullscreen_or_active_input() {
        let _guard = focus_dnd_guard();
        set_focus_dnd_enabled(false);
        let mut engine = PerceptionEngine::new();

        let mut fullscreen = sample(100);
        fullscreen.is_fullscreen = true;
        fullscreen.window_title = "game".into();
        assert_eq!(engine.step(fullscreen, 100), PerceptionAction::None);
        assert_eq!(
            engine.affect().dnd,
            0.0,
            "关闭专注模式时全屏不得置勿扰"
        );

        let mut busy = sample(200);
        busy.window_title = "editor".into();
        assert_eq!(engine.step(busy, 110), PerceptionAction::None);
        assert_eq!(
            engine.affect().dnd,
            0.0,
            "日常连续操作绝不把勿扰度累加高"
        );

        let mut paused = sample(3_000);
        paused.window_title = "editor".into();
        engine.step(paused, 120);
        assert_eq!(engine.affect().dnd, 0.0, "关闭专注模式时勿扰恒为 0");

        set_focus_dnd_enabled(true);
    }

    #[test]
    fn focus_then_pause_raises_care_and_fires_a_proactive() {
        let mut engine = PerceptionEngine::new();
        let mut now = 1_000u64;
        let mut fired = false;
        for _round in 0..2 {
            for _ in 0..3 {
                let mut busy = sample(200);
                busy.window_title = "editor".into();
                assert_eq!(engine.step(busy, now), PerceptionAction::None);
                now += 2;
            }
            let mut pause = sample(3_000);
            pause.window_title = "editor".into();
            if let PerceptionAction::Proactive { kind, summary, .. } = engine.step(pause, now) {
                assert_eq!(kind, "idle");
                assert!(!summary.trim().is_empty(), "转折摘要不能为空");
                fired = true;
            }
            now += 2;
        }
        assert!(engine.affect().care > 0.0, "专注转停顿必须提升关心度");
        assert!(fired, "跨过关心度阈值要产出主动搭话");
    }

    #[test]
    fn dirty_roi_yields_a_glance_at_its_center_and_is_rate_limited() {
        let mut engine = PerceptionEngine::new();
        let mut first = sample(3_000);
        first.window_title = "editor".into();
        first.diff_ratio = 0.12;
        first.dirty_roi = Some(roi_at());
        match engine.step(first, 10) {
            PerceptionAction::Glance(command) => {
                assert_eq!(command.reason, "局部变化");
                assert!((command.x - 0.375).abs() < 1e-6, "x = {}", command.x);
                assert!((command.y - 0.625).abs() < 1e-6, "y = {}", command.y);
                assert_eq!(command.at, 10);
            }
            other => panic!("应产出视线轻瞥，实际 {other:?}"),
        }

        let mut second = sample(3_000);
        second.window_title = "editor".into();
        second.diff_ratio = 0.12;
        second.dirty_roi = Some(roi_at());
        assert_eq!(
            engine.step(second, 20),
            PerceptionAction::None,
            "25 秒内的第二次轻瞥要被节流"
        );
    }

    #[test]
    fn repeated_high_diff_raises_curiosity_and_carries_the_roi() {
        let mut engine = PerceptionEngine::new();
        let roi = roi_at();
        let mut fired = None;
        for i in 0..4u64 {
            let mut busy = sample(3_000);
            busy.window_title = "editor".into();
            busy.diff_ratio = 0.2;
            busy.dirty_roi = Some(roi);
            if let PerceptionAction::Proactive {
                kind,
                roi: carried,
                ..
            } = engine.step(busy, 100 + i * 3)
            {
                fired = Some((kind, carried));
                break;
            }
        }
        let (kind, carried) = fired.expect("好奇度跨阈值要产出主动搭话");
        assert_eq!(kind, "idle");
        assert_eq!(carried, Some(roi), "主动搭话要带上脏区喂给 record_with_roi");
    }

    #[test]
    fn behavior_board_is_a_fixed_ring_capped_at_sixty_four() {
        let mut engine = PerceptionEngine::new();
        for i in 0..(BOARD_CAPACITY as u64 + 20) {
            let mut item = sample(3_000);
            item.at_ms = i;
            engine.step(item, i);
        }
        assert_eq!(engine.board_len(), BOARD_CAPACITY);
        let front = engine.board.front().expect("状态板非空");
        assert_eq!(front.at_ms, 20, "最老的 20 条应被挤出去");
    }

    #[test]
    fn affect_json_exposes_the_three_weighted_components() {
        let state = AffectState {
            care: 1.7,
            curiosity: -2.0,
            dnd: 0.5,
        }
        .clamped();
        assert_eq!(state.care, 1.0);
        assert_eq!(state.curiosity, 0.0);
        let value = state.to_json();
        assert_eq!(value["care"], 1.0);
        assert_eq!(value["curiosity"], 0.0);
        assert_eq!(value["dnd"], 0.5);
    }

    #[test]
    fn mouse_movement_alone_never_counts_as_typing() {
        // 首次采样：记录基线（鼠标坐标 + dwTime），不算键盘输入。
        let (mut tick, mut dw, mut cursor) = observe_keyboard_activity(
            0,
            0,
            None,
            InputSample {
                now_ms: 1_000,
                input_dw: 900,
                cursor: Some((100, 100)),
                key_pressed: false,
            },
        );
        assert_eq!(tick, 0, "初始化不算键盘输入");
        assert_eq!(dw, 900);
        assert_eq!(cursor, Some((100, 100)));
        assert!(!is_typing_at(tick, 1_500, 800));

        // 仅鼠标移动：dwTime 前进、坐标也变了 ⇒ 绝不更新键盘时间戳。
        let next = observe_keyboard_activity(
            tick,
            dw,
            cursor,
            InputSample {
                now_ms: 2_000,
                input_dw: 1_900,
                cursor: Some((140, 120)),
                key_pressed: false,
            },
        );
        tick = next.0;
        dw = next.1;
        cursor = next.2;
        assert_eq!(tick, 0, "鼠标移动不能算成键盘输入");
        assert_eq!(dw, 1_900);
        assert_eq!(cursor, Some((140, 120)));
        assert!(
            !is_typing_at(tick, 2_000, 800),
            "只有鼠标在动时必须判为没有打字"
        );

        // 真实键盘敲击：扫到按键 ⇒ 立刻刷新键盘时间戳并触发打字避让。
        let (tick, _, _) = observe_keyboard_activity(
            tick,
            dw,
            cursor,
            InputSample {
                now_ms: 3_000,
                input_dw: 3_000,
                cursor: Some((140, 120)),
                key_pressed: true,
            },
        );
        assert_eq!(tick, 3_000);
        assert!(is_typing_at(tick, 3_200, 800));
        assert_eq!(keyboard_idle_ms(tick, 3_200), Some(200));
        assert!(!is_typing_at(tick, 4_000, 800), "超过阈值就不再算正在打字");
    }

    #[test]
    fn dw_change_without_cursor_movement_counts_as_keyboard() {
        let prev = Some((50, 50));
        // 已初始化 + dwTime 变了但鼠标坐标没动 ⇒ 键盘敲击。
        let (tick, _, _) = observe_keyboard_activity(
            0,
            1_000,
            prev,
            InputSample {
                now_ms: 1_500,
                input_dw: 1_480,
                cursor: prev,
                key_pressed: false,
            },
        );
        assert_eq!(tick, 1_480);
        assert!(is_typing_at(tick, 1_600, 500));

        // 从未检测到键盘输入 ⇒ 永不判为正在打字。
        assert!(!is_typing_at(0, 10_000, 10_000));
        assert_eq!(keyboard_idle_ms(0, 10_000), None);
    }
}
