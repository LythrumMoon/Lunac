//! Desktop-pet proactive reaction engine (Batch 21).
//!
//! 事件驱动的主动搭话：后台把「真实发生过的事」记进来（插件依赖装完 / 装失败、
//! 全局音频桥切不回默认播放设备…），气泡侧按需 `drain_pending()` 取走。
//!
//! 三条硬口径：
//!   · **零 token** —— 默认消息走 `template_message` 本地模板，不调模型；
//!   · **零轮询** —— 没有后台线程、没有定时器，只有事件到达时才写一条；
//!   · **冷却闸** —— 距上次发起不足 `cooldown_secs` 就丢弃（`"test"` 是唯一例外）。
//!
//! 状态全在进程内的 `OnceLock<Mutex<ProactiveState>>` 里，判定逻辑全部落在
//! `ProactiveState` 的方法上（纯函数、带 `now` 参数）—— 单测各建各的实例，
//! 不碰进程级单例，并行跑不会互相干扰。
//!
//! 架构解耦切片 D1：本文件原在 `lunac-core/src/pet_proactive.rs`，整体搬进
//! `lunac-pet` 子 crate（逻辑逐行不变）。原来两处直读
//! `crate::pet_perception::affect_snapshot().dnd` 的地方改成问一个注入的
//! 勿扰探针（[`register_dnd_probe`]），这样本 crate 不反向依赖宿主。

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::NormalizedRect;

/// 勿扰探针：宿主的感知引擎（`lunac-core::pet_perception`）在初始化时注入进来，
/// 回答「现在是不是全屏 / 专注勿扰」。
///
/// 本 crate 不知道感知引擎长什么样，只知道这一个 `fn() -> bool`；未注册时
/// 恒为 `false` —— 与感知引擎默认勿扰度 `0.0` 完全同口径。
pub type DndProbe = fn() -> bool;

/// 进程级探针槽（宿主只注册一次）。
static DND_PROBE: OnceLock<DndProbe> = OnceLock::new();

/// 注册勿扰探针。
///
/// **幂等**：只认第一次注册，重复调用是 no-op（宿主可在多个入口放心调用）。
pub fn register_dnd_probe(probe: DndProbe) {
    let _ = DND_PROBE.set(probe);
}

/// 当前是否处于勿扰（未注册探针时恒为 `false`）。
fn is_dnd_active() -> bool {
    DND_PROBE.get().map(|probe| probe()).unwrap_or(false)
}

/// 冷却默认值（秒）——5 分钟。
pub const DEFAULT_COOLDOWN_SECS: u64 = 300;
/// 冷却下限（秒）。低于它等于没有闸门，事件一来就会刷屏。
pub const MIN_COOLDOWN_SECS: u64 = 15;
/// 冷却上限（秒）。用户填多大都按它截断。
pub const MAX_COOLDOWN_SECS: u64 = 3600;
/// 事件环形缓冲上限 —— 只留最近 20 条。
pub const MAX_EVENTS: usize = 20;

/// 合法的事件种类。未知种类一律按 `"test"` 处理（最保守：不进模板分支）。
pub const KINDS: [&str; 7] = [
    "chat_done",
    "chat_error",
    "download_done",
    "download_error",
    "audio_disconnect",
    "idle",
    "test",
];

/// 一条主动事件。
#[derive(Clone, Debug, PartialEq)]
pub struct ProactiveEvent {
    pub id: u64,
    pub kind: String,
    pub title: String,
    pub message: String,
    pub at: u64,
    pub delivered: bool,
    /// 事件关联的脏区（可选，Slice B1：感知引擎的转折摘要会带上它）。
    pub roi: Option<NormalizedRect>,
}

impl ProactiveEvent {
    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "id": self.id,
            "kind": self.kind,
            "title": self.title,
            "message": self.message,
            "at": self.at,
            "delivered": self.delivered,
        });
        if let (Some(roi), Some(map)) = (self.roi, value.as_object_mut()) {
            map.insert(
                "roi".to_string(),
                json!({
                    "x": roi.x,
                    "y": roi.y,
                    "width": roi.width,
                    "height": roi.height,
                }),
            );
        }
        value
    }
}

/// 主动搭话的运行时状态。
pub struct ProactiveState {
    enabled: bool,
    cooldown_secs: u64,
    last_fired_at: Option<u64>,
    /// 计时起点：引擎实例创建时的 unix 秒，`last_fired_at` 为空时由它兜底算倒计时。
    pub started_at: u64,
    /// 最近一次触发的原因（事件种类，或心跳固定 `"heartbeat"`）。
    pub last_reason: String,
    next_id: u64,
    events: VecDeque<ProactiveEvent>,
    /// 全屏 / 专注勿扰自动静音（Slice H1b，默认开）。
    dnd: bool,
    /// 5 个场景触发器的开关（`buildDone` / `downloadDone` / `idleRemind` /
    /// `highLoad`…）：缺省视为开启，只有显式 `false` 才拦。
    scenes: std::collections::HashMap<String, bool>,
    /// 人格专属空闲句（Slice H1b）：非空时顶掉内置心跳语料。
    custom_idle_lines: Vec<String>,
}

impl Default for ProactiveState {
    fn default() -> Self {
        Self {
            enabled: true,
            cooldown_secs: DEFAULT_COOLDOWN_SECS,
            last_fired_at: None,
            started_at: now_secs(),
            last_reason: String::new(),
            next_id: 1,
            events: VecDeque::new(),
            dnd: true,
            scenes: std::collections::HashMap::new(),
            custom_idle_lines: Vec::new(),
        }
    }
}

impl ProactiveState {
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn set_cooldown_secs(&mut self, secs: u64) {
        self.cooldown_secs = clamp_cooldown(secs);
    }

    /// 全屏 / 专注勿扰自动静音开关（默认开）。
    pub fn set_dnd(&mut self, dnd: bool) {
        self.dnd = dnd;
    }

    /// 5 个场景触发器的开关表：缺省视为开启，只有显式 `false` 才拦。
    pub fn set_scenes(&mut self, scenes: std::collections::HashMap<String, bool>) {
        self.scenes = scenes;
    }

    /// 人格专属空闲句（空表 = 回落内置心跳语料）。
    pub fn set_custom_idle_lines(&mut self, lines: Vec<String>) {
        self.custom_idle_lines = lines
            .into_iter()
            .filter(|line| !line.trim().is_empty())
            .collect();
    }

    /// 距下一次允许发起还差多少秒（0 = 已解禁 / 从没发过）。
    pub fn cooldown_remaining(&self, now: u64) -> u64 {
        match self.last_fired_at {
            Some(last) => self.cooldown_secs.saturating_sub(now.saturating_sub(last)),
            None => 0,
        }
    }

    /// 倒计时口径（实时）：从 `last_fired_at` 或 `started_at` 起算，距下一次
    /// 允许发起还差多少秒。关闭开关时为 `None`（前端显示「已暂停」）。
    pub fn next_trigger_in_secs(&self, now: u64) -> Option<u64> {
        if !self.enabled {
            return None;
        }
        let base = self.last_fired_at.unwrap_or(self.started_at);
        Some(self.cooldown_secs.saturating_sub(now.saturating_sub(base)))
    }

    pub fn has_pending(&self) -> bool {
        self.events.iter().any(|event| !event.delivered)
    }

    /// 记一条事件。被「关闭」或「冷却」挡下时返回 `None`。
    ///
    /// 两条闸门的口径：
    ///   · `enabled` 是用户对「自主搭话」的开关 —— 真实事件（下载完成 / 音频断开…）
    ///     必须尊重它：关掉就是不许角色自己开口。
    ///   · `cooldown` 是节流闸 —— 只被显式 `"test"` 绕开。
    ///
    /// `"test"` 同时绕过两条：它是用户在控制台亲手点的「测一下」，本来就是显式请求，
    /// 关着开关时点它也得有反应，否则那颗按钮就是个死键。
    pub fn record(&mut self, kind: &str, summary: &str, now: u64) -> Option<ProactiveEvent> {
        self.record_with_roi(kind, summary, None, now)
    }

    /// 记一条带脏区的事件（Slice B1）。闸门口径与 `record` 完全一致。
    pub fn record_with_roi(
        &mut self,
        kind: &str,
        summary: &str,
        roi: Option<NormalizedRect>,
        now: u64,
    ) -> Option<ProactiveEvent> {
        let kind = normalize_kind(kind);
        let is_test = kind == "test";
        if !self.enabled && !is_test {
            return None;
        }
        if !is_test && self.cooldown_remaining(now) > 0 {
            return None;
        }
        // Slice H1b：全屏 / 专注勿扰静默 + 5 场景触发器的显式关停（`test` 两条都绕开）。
        if !is_test {
            if self.dnd && is_dnd_active() {
                return None;
            }
            if let Some(key) = scene_key_for_kind(&kind) {
                if self.scenes.get(key) == Some(&false) {
                    return None;
                }
            }
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let event = ProactiveEvent {
            id,
            title: title_for(&kind),
            message: template_message(&kind, summary),
            kind: kind.clone(),
            at: now,
            delivered: false,
            roi,
        };
        self.last_fired_at = Some(now);
        self.last_reason = kind;
        self.events.push_back(event.clone());
        while self.events.len() > MAX_EVENTS {
            self.events.pop_front();
        }
        Some(event)
    }

    /// 取走所有未投递的事件（并标记为已投递）。
    pub fn drain_pending(&mut self) -> Vec<ProactiveEvent> {
        let mut taken = Vec::new();
        for event in self.events.iter_mut() {
            if !event.delivered {
                event.delivered = true;
                taken.push(event.clone());
            }
        }
        taken
    }

    /// 取走已有真实事件；若一条都没有且开关打开、距 `last_fired_at`（没有则
    /// `started_at`）已满一个 `cooldown_secs`，就真实产出一条自然口语的陪伴
    /// 心跳（0 token 本地模板）并立即标成已投递，同时把 `last_reason` 记成
    /// `"heartbeat"`。
    pub fn drain_or_idle(&mut self, now: u64) -> Vec<ProactiveEvent> {
        let taken = self.drain_pending();
        if !taken.is_empty() {
            return taken;
        }
        if !self.enabled {
            return Vec::new();
        }
        let base = self.last_fired_at.unwrap_or(self.started_at);
        if now.saturating_sub(base) < self.cooldown_secs {
            return Vec::new();
        }
        // Slice H1b：勿扰 / `idleRemind` 关停时连心跳都不产。
        if self.dnd && is_dnd_active() {
            return Vec::new();
        }
        if self.scenes.get("idleRemind") == Some(&false) {
            return Vec::new();
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let message = if self.custom_idle_lines.is_empty() {
            heartbeat_message(now)
        } else {
            let index = (now as usize) % self.custom_idle_lines.len();
            self.custom_idle_lines[index].clone()
        };
        let event = ProactiveEvent {
            id,
            kind: "idle".to_string(),
            title: title_for("idle"),
            message,
            at: now,
            delivered: true,
            roi: None,
        };
        self.last_fired_at = Some(now);
        self.last_reason = "heartbeat".to_string();
        self.events.push_back(event.clone());
        while self.events.len() > MAX_EVENTS {
            self.events.pop_front();
        }
        vec![event]
    }

    pub fn status_json(&self, now: u64) -> String {
        let events: Vec<Value> = self.events.iter().map(ProactiveEvent::to_json).collect();
        json!({
            "ok": true,
            "enabled": self.enabled,
            "cooldownSecs": self.cooldown_secs,
            "cooldownRemaining": self.cooldown_remaining(now),
            "nextTriggerInSecs": self.next_trigger_in_secs(now),
            "lastFiredAt": self.last_fired_at,
            "lastReason": self.last_reason,
            "pending": self.has_pending(),
            "dnd": self.dnd,
            "scenes": self.scenes,
            "events": events,
        })
        .to_string()
    }

    pub fn drain_json(&mut self) -> String {
        let items: Vec<Value> = self
            .drain_pending()
            .iter()
            .map(ProactiveEvent::to_json)
            .collect();
        json!({ "ok": true, "events": items }).to_string()
    }

    pub fn drain_or_idle_json(&mut self, now: u64) -> String {
        let items: Vec<Value> = self
            .drain_or_idle(now)
            .iter()
            .map(ProactiveEvent::to_json)
            .collect();
        json!({ "ok": true, "events": items }).to_string()
    }
}

fn state() -> &'static Mutex<ProactiveState> {
    static STATE: OnceLock<Mutex<ProactiveState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(ProactiveState::default()))
}

fn with_state<T>(f: impl FnOnce(&mut ProactiveState) -> T) -> T {
    let mut guard = match state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    f(&mut guard)
}

/// 当前 unix 秒。取不到就返回 0（宁可冷却闸失灵，也不能 panic）。
fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 把任意输入收敛成合法冷却值（clamp 到 `15..=3600`）。
pub fn clamp_cooldown(value: u64) -> u64 {
    value.clamp(MIN_COOLDOWN_SECS, MAX_COOLDOWN_SECS)
}

/// 心跳陪伴语料 —— 自然口语，按时间轮换，零 emoji。
const HEARTBEAT_LINES: [&str; 5] = [
    "我在这儿呢，需要搭把手就叫我。",
    "忙你的，我安静陪着。",
    "歇口气喝口水再继续也不迟。",
    "这会儿还顺利吗？卡住了就跟我说。",
    "有需要随时喊我一声。",
];

/// 心跳陪伴文案（0 token，本地轮换）。
fn heartbeat_message(now: u64) -> String {
    let index = (now as usize) % HEARTBEAT_LINES.len();
    HEARTBEAT_LINES[index].to_string()
}

/// 事件种类归一：只认白名单里的值，其余一律 `"test"`。
pub fn normalize_kind(kind: &str) -> String {
    let lower = kind.trim().to_ascii_lowercase();
    if KINDS.contains(&lower.as_str()) {
        lower
    } else {
        "test".to_string()
    }
}

fn title_for(kind: &str) -> String {
    match kind {
        "chat_done" => "对话完成",
        "chat_error" => "对话出错",
        "download_done" => "下载完成",
        "download_error" => "下载失败",
        "audio_disconnect" => "音频已断开",
        "idle" => "空闲陪伴",
        _ => "主动搭话",
    }
    .to_string()
}

/// 本地模板消息 —— **不调模型，0 token**。
///
/// `summary` 是事件附带的短说明（插件名 / 报错摘要），模板只负责把「发生了什么事」
/// 说成人话；空摘要退回一句通用的。
pub fn template_message(kind: &str, summary: &str) -> String {
    let detail = summary.trim();
    match normalize_kind(kind).as_str() {
        "chat_done" if detail.is_empty() => "刚才那轮聊完啦。".to_string(),
        "chat_done" => format!("刚才那轮聊完啦：{detail}"),
        "chat_error" if detail.is_empty() => "刚才那轮好像出问题了，要不要再看看？".to_string(),
        "chat_error" => format!("刚才那轮好像出问题了：{detail}"),
        "download_done" if detail.is_empty() => "下载装好啦，可以用了。".to_string(),
        "download_done" => format!("「{detail}」装好啦，可以用了。"),
        "download_error" if detail.is_empty() => "刚才那个下载没成功，等会儿再试试吧。".to_string(),
        "download_error" => format!("「{detail}」没装成功，等会儿再试试吧。"),
        "audio_disconnect" if detail.is_empty() => "音频好像断开了，我盯着呢。".to_string(),
        "audio_disconnect" => format!("音频好像断开了：{detail}"),
        "idle" if detail.is_empty() => "你在忙吗？我在这儿陪着你呢。".to_string(),
        "idle" => detail.to_string(),
        // `test` 以及任何未知种类
        _ if detail.is_empty() => "主动搭话测试：我一直都在哦。".to_string(),
        _ => format!("主动搭话测试：{detail}"),
    }
}

/// 记录一条事件（进程级）。被关闭 / 冷却挡下时返回 `None`。
///
/// 调用方**永远不需要**为它的失败做处理：主动搭话是锦上添花，绝不能反过来
/// 让真正的事情（装依赖 / 切音频）失败。
pub fn record_event(kind: &str, summary: &str) -> Option<ProactiveEvent> {
    let now = now_secs();
    with_state(|state| state.record(kind, summary, now))
}

/// 记一条带脏区的主动事件（进程级，Slice B1）。
pub fn record_with_roi(
    kind: &str,
    summary: &str,
    roi: Option<NormalizedRect>,
) -> Option<ProactiveEvent> {
    let now = now_secs();
    with_state(|state| state.record_with_roi(kind, summary, roi, now))
}

/// 主动反应总开关当前是否打开（桌宠隐藏 / 关闭时感知线程据此深度休眠）。
pub fn is_enabled() -> bool {
    with_state(|state| state.enabled)
}

/// 关掉 / 打开事件闸。控制台把 `proactive.enabled` 同步进来。
pub fn set_enabled(enabled: bool) {
    with_state(|state| state.set_enabled(enabled));
}

/// 事件种类 ⇒ 5 场景触发器里的开关键（`None` = 不归任何场景管，如 `"test"`）。
pub fn scene_key_for_kind(kind: &str) -> Option<&'static str> {
    match normalize_kind(kind).as_str() {
        "chat_done" | "chat_error" => Some("buildDone"),
        "download_done" | "download_error" => Some("downloadDone"),
        "idle" => Some("idleRemind"),
        "audio_disconnect" => Some("highLoad"),
        _ => None,
    }
}

/// 设置冷却（自动 clamp 到 `15..=3600`）。
pub fn set_cooldown_secs(secs: u64) {
    with_state(|state| state.set_cooldown_secs(secs));
}

/// 全屏 / 专注勿扰自动静音开关。
pub fn set_dnd(dnd: bool) {
    with_state(|state| state.set_dnd(dnd));
}

/// 5 个场景触发器的开关表（缺省视为开启）。
pub fn set_scenes(scenes: std::collections::HashMap<String, bool>) {
    with_state(|state| state.set_scenes(scenes));
}

/// 人格专属空闲句（空表 = 回落内置心跳语料）。
pub fn set_custom_idle_lines(lines: Vec<String>) {
    with_state(|state| state.set_custom_idle_lines(lines));
}

/// 还有多少秒才允许下一条主动消息（0 = 已解禁 / 从没发过）。
pub fn cooldown_remaining() -> u64 {
    let now = now_secs();
    with_state(|state| state.cooldown_remaining(now))
}

/// 是否有尚未投递的事件。
pub fn has_pending() -> bool {
    with_state(|state| state.has_pending())
}

/// 取走所有未投递的事件（并标记为已投递）。
pub fn drain_pending() -> Vec<ProactiveEvent> {
    with_state(|state| state.drain_pending())
}

/// `GET /api/pet/proactive/events` 的载荷：最近事件 + 剩余冷却 + pending 标志。
pub fn status_json() -> String {
    let now = now_secs();
    with_state(|state| state.status_json(now))
}

/// `POST /api/pet/proactive/drain` 的载荷。
pub fn drain_json() -> String {
    with_state(|state| state.drain_json())
}

/// `POST /api/pet/proactive/drain` 的载荷（带空闲陪伴自动触发）：先取真实事件，
/// 没有且冷却已满时产出一条 `"idle"`（0 token 本地模板）。
pub fn drain_or_idle_json() -> String {
    let now = now_secs();
    with_state(|state| state.drain_or_idle_json(now))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每个用例一个独立实例 —— 不碰进程级单例，并行跑不会互相干扰。
    /// `started_at` 置 0，由用例自己指定计时起点。
    fn fresh() -> ProactiveState {
        let mut state = ProactiveState::default();
        state.started_at = 0;
        state
    }

    #[test]
    fn cooldown_clamps_to_the_allowed_range() {
        assert_eq!(clamp_cooldown(0), MIN_COOLDOWN_SECS);
        assert_eq!(clamp_cooldown(14), MIN_COOLDOWN_SECS);
        assert_eq!(clamp_cooldown(300), 300);
        assert_eq!(clamp_cooldown(99_999), MAX_COOLDOWN_SECS);
    }

    #[test]
    fn unknown_kinds_fall_back_to_test() {
        assert_eq!(normalize_kind("chat_done"), "chat_done");
        assert_eq!(normalize_kind("  IDLE "), "idle");
        assert_eq!(normalize_kind("nope"), "test");
        assert_eq!(normalize_kind(""), "test");
    }

    #[test]
    fn templates_are_local_and_never_empty() {
        for kind in KINDS {
            let empty = template_message(kind, "");
            assert!(!empty.trim().is_empty(), "{kind} 的空摘要模板不能为空");
            let with_summary = template_message(kind, "  hello  ");
            assert!(with_summary.contains("hello"), "{kind}: {with_summary}");
        }
        assert!(template_message("download_done", "pet").contains("pet"));
        assert!(template_message("nope", "x").starts_with("主动搭话测试"));
    }

    #[test]
    fn cooldown_gate_blocks_a_second_event_but_test_bypasses_it() {
        let mut state = fresh();
        let t0 = 1_000;
        assert!(state.record("chat_done", "a", t0).is_some());
        assert!(
            state.record("chat_done", "b", t0 + 10).is_none(),
            "冷却期内第二条应被丢弃"
        );
        assert!(
            state.record("chat_done", "c", t0 + DEFAULT_COOLDOWN_SECS).is_some(),
            "冷却结束后应恢复"
        );
        assert!(
            state.record("test", "手动", t0 + DEFAULT_COOLDOWN_SECS + 1).is_some(),
            "test 必须绕开冷却"
        );
    }

    #[test]
    fn disabled_state_drops_real_events_but_keeps_the_manual_test() {
        let mut state = fresh();
        state.set_enabled(false);
        assert!(
            state.record("download_done", "pet", 10).is_none(),
            "关掉主动搭话后，真实事件不该自己开口"
        );
        assert!(!state.has_pending());
        assert!(
            state.record("test", "手动", 10).is_some(),
            "手动测试是显式请求，关着开关也要有反应"
        );
        state.set_enabled(true);
        // `test` 也算一次「刚发过」，所以真实事件要等过冷却。
        let after_cooldown = 10 + DEFAULT_COOLDOWN_SECS;
        assert!(state.record("download_done", "pet", after_cooldown).is_some());
        assert!(
            state.record("download_done", "pet", after_cooldown + 10).is_none(),
            "打开开关后冷却闸照常生效"
        );
    }

    #[test]
    fn ring_buffer_is_capped_at_twenty_events() {
        let mut state = fresh();
        // test 绕开冷却，可以一口气打满环形缓冲。
        for i in 0..(MAX_EVENTS + 7) {
            assert!(state.record("test", &format!("第 {i} 条"), i as u64).is_some());
        }
        assert_eq!(state.events.len(), MAX_EVENTS);
        let first = state.events.front().expect("非空");
        assert!(
            first.message.contains("第 7 条"),
            "最老的 7 条应被挤出去，实际队首是：{}",
            first.message
        );
    }

    #[test]
    fn drain_marks_events_delivered_and_clears_pending() {
        let mut state = fresh();
        state.record("test", "一", 1);
        assert!(state.has_pending());
        let taken = state.drain_pending();
        assert_eq!(taken.len(), 1);
        assert!(!state.has_pending(), "drain 之后不该再有未投递事件");
        assert!(state.drain_pending().is_empty(), "第二次 drain 应为空");
    }

    #[test]
    fn drain_or_idle_first_poll_only_starts_the_clock() {
        let mut state = fresh();
        let t0 = 5_000;
        state.started_at = t0;
        assert!(
            state.drain_or_idle(t0).is_empty(),
            "刚起钟时冷却未满，不该立刻刷屏"
        );
        assert_eq!(state.last_fired_at, None, "不应提前写 last_fired_at");
        assert!(!state.has_pending(), "不应留下未投递事件");
    }

    #[test]
    fn drain_or_idle_returns_real_events_first() {
        let mut state = fresh();
        state.record("download_done", "pet", 100);
        let taken = state.drain_or_idle(100);
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].kind, "download_done");
        assert!(taken[0].delivered, "取走的事件必须已标记投递");
        assert!(!state.has_pending());
    }

    #[test]
    fn drain_or_idle_waits_for_cooldown_then_emits_idle() {
        let mut state = fresh();
        let t0 = 2_000;
        state.started_at = t0;
        assert!(state.drain_or_idle(t0).is_empty(), "冷却未满不该开口");
        assert!(
            state.drain_or_idle(t0 + 10).is_empty(),
            "冷却未满时不该产出 idle"
        );
        let ready_at = t0 + DEFAULT_COOLDOWN_SECS;
        let taken = state.drain_or_idle(ready_at);
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].kind, "idle");
        assert!(taken[0].delivered);
        assert_eq!(
            state.last_reason, "heartbeat",
            "心跳触发要把原因记成 heartbeat"
        );
        assert_eq!(
            state.last_fired_at,
            Some(ready_at),
            "产出后应推进 last_fired_at"
        );
        assert!(state.drain_or_idle(ready_at + 1).is_empty(), "下一轮冷却重新计时");
        let again = state.drain_or_idle(ready_at + DEFAULT_COOLDOWN_SECS);
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].kind, "idle");
    }

    #[test]
    fn drain_or_idle_never_emits_idle_when_disabled() {
        let mut state = fresh();
        state.set_enabled(false);
        let t0 = 3_000;
        assert!(state.drain_or_idle(t0).is_empty());
        assert!(state.drain_or_idle(t0 + 10).is_empty());
        assert!(
            state.drain_or_idle(t0 + DEFAULT_COOLDOWN_SECS * 4).is_empty(),
            "关掉开关后绝不产出 idle"
        );
        assert!(!state.has_pending());
    }

    #[test]
    fn scenes_gate_their_events_and_custom_idle_lines_take_over_the_heartbeat() {
        assert_eq!(scene_key_for_kind("chat_done"), Some("buildDone"));
        assert_eq!(scene_key_for_kind("download_error"), Some("downloadDone"));
        assert_eq!(scene_key_for_kind("audio_disconnect"), Some("highLoad"));
        assert_eq!(scene_key_for_kind("test"), None, "test 不归任何场景管");

        let mut state = fresh();
        // 关掉 dnd 闸，避免进程级感知快照干扰本用例。
        state.set_dnd(false);
        let mut scenes = std::collections::HashMap::new();
        scenes.insert("downloadDone".to_string(), false);
        scenes.insert("idleRemind".to_string(), false);
        state.set_scenes(scenes);
        assert!(
            state.record("download_done", "pet", 100).is_none(),
            "downloadDone 关掉后对应事件必须被拦下"
        );
        assert!(
            state.record("chat_done", "聊完", 100).is_some(),
            "没被关的场景照常放行"
        );
        let _ = state.drain_pending();
        let ready_at = 100 + DEFAULT_COOLDOWN_SECS;
        assert!(
            state.drain_or_idle(ready_at).is_empty(),
            "idleRemind 关掉后不该产出心跳"
        );

        // 场景恢复默认（缺省视为开启）+ 人格专属句。
        state.set_scenes(std::collections::HashMap::new());
        let lines = vec!["专属句一".to_string(), "专属句二".to_string()];
        state.set_custom_idle_lines(lines);
        let at = ready_at + 1;
        let taken = state.drain_or_idle(at);
        assert_eq!(taken.len(), 1);
        let expected = ["专属句一", "专属句二"][(at as usize) % 2];
        assert_eq!(taken[0].message, expected, "custom_idle_lines 必须顶掉内置心跳句");
    }

    #[test]
    fn status_json_reports_events_and_cooldown() {
        let mut state = fresh();
        state.record("test", "你好", 1_000);
        let raw = state.status_json(1_010);
        let parsed: Value = serde_json::from_str(&raw).expect("status_json 是合法 JSON");
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["pending"], true);
        assert_eq!(parsed["events"][0]["kind"], "test");
        assert_eq!(parsed["cooldownSecs"], DEFAULT_COOLDOWN_SECS);
        assert_eq!(
            parsed["cooldownRemaining"],
            DEFAULT_COOLDOWN_SECS - 10,
            "剩余冷却 = 冷却值 - 已过去的时间"
        );
        assert_eq!(
            parsed["nextTriggerInSecs"],
            DEFAULT_COOLDOWN_SECS - 10,
            "实时倒计时与剩余冷却同口径"
        );
        assert_eq!(parsed["lastFiredAt"], 1_000);
        assert_eq!(parsed["lastReason"], "test");
    }

    #[test]
    fn status_json_turns_the_countdown_off_when_disabled() {
        let mut state = fresh();
        state.started_at = 1_000;
        state.set_enabled(false);
        let raw = state.status_json(1_010);
        let parsed: Value = serde_json::from_str(&raw).expect("status_json 是合法 JSON");
        assert!(parsed["nextTriggerInSecs"].is_null(), "关闭时倒计时为 null");
        assert!(parsed["lastFiredAt"].is_null(), "还没触发过时为 null");
    }

    #[test]
    fn countdown_counts_from_started_at_before_the_first_fire() {
        let mut state = fresh();
        state.started_at = 4_000;
        assert_eq!(
            state.next_trigger_in_secs(4_100),
            Some(DEFAULT_COOLDOWN_SECS - 100)
        );
        assert_eq!(state.next_trigger_in_secs(9_999), Some(0));
    }
}
