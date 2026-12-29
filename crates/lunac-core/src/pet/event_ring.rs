//! 非问答式事件流（Wave 2 · W2-3）。
//!
//! 桌宠不再「每 N 分钟抓一次屏再问模型」：它把应用切换 / OCR 变化 / 连击触摸 /
//! 构建完成 / 久坐阈值这些**轻量事件**攒在本地内存的定长环形队列里（0 LLM 消耗），
//! 只有当显著度门控（[`should_flush_delta`]）判定「确实有实质变化」时，才把一份
//! 严格 ≤ [`DELTA_MAX_CHARS`] 字的 `[DELTA]` 结构化差分快照交给上层。
//!
//! 另一个一等公民是**静默权**：模型可以只回 `[SKIP]`（或只带表演标签、没有正文的
//! `PERFORM_ONLY`），此时事件被本地合并丢弃，并进入 2m → 4m → 8m（封顶）的退避；
//! 用户手动发话后 [`EventRing::reset_backoff`] 复位。

use std::collections::VecDeque;

/// 环形队列上限：最多保留最近 30 条事件。
pub const EVENT_RING_CAP: usize = 30;
/// 时间窗：超过 5 分钟的事件直接过期（哪怕还没到 30 条）。
pub const EVENT_RING_WINDOW_MS: u64 = 5 * 60 * 1000;
/// `[DELTA]` 快照的严格字符上限（按 Unicode 字符计，不是字节）。
pub const DELTA_MAX_CHARS: usize = 200;
/// OCR 文本变化率门限（0.35 = 35%）。
pub const OCR_CHANGE_RATIO: f64 = 0.35;
/// 连续触摸多少次算「连续触摸」。
pub const TOUCH_COMBO_THRESHOLD: u32 = 3;
/// 久坐阈值：空闲达到该值算「久坐」。
pub const IDLE_SIT_THRESHOLD_MS: u64 = 15 * 60 * 1000;
/// `[SKIP]` 退避：起点 2 分钟，翻倍封顶 8 分钟。
pub const SKIP_BACKOFF_BASE_MS: u64 = 2 * 60 * 1000;
pub const SKIP_BACKOFF_MAX_MS: u64 = 8 * 60 * 1000;

/// 事件种类（都是本地可观测、无需模型参与的信号）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PetEventKind {
    AppSwitch,
    OcrChange,
    TouchCombo,
    BuildDone,
    IdleThreshold,
}

impl PetEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PetEventKind::AppSwitch => "AppSwitch",
            PetEventKind::OcrChange => "OcrChange",
            PetEventKind::TouchCombo => "TouchCombo",
            PetEventKind::BuildDone => "BuildDone",
            PetEventKind::IdleThreshold => "IdleThreshold",
        }
    }
}

/// 单条轻量事件。字段按种类二选一填充，其余留默认值。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PetEvent {
    pub kind: PetEventKind,
    /// 事件发生的毫秒时刻（与 `now_millis()` 同一时基）。
    pub at_ms: u64,
    pub app: String,
    pub title: String,
    pub ocr: String,
    pub touch_count: u32,
    pub idle_ms: u64,
    pub note: String,
}

impl PetEvent {
    fn base(kind: PetEventKind, at_ms: u64) -> Self {
        Self {
            kind,
            at_ms,
            app: String::new(),
            title: String::new(),
            ocr: String::new(),
            touch_count: 0,
            idle_ms: 0,
            note: String::new(),
        }
    }

    pub fn app_switch(at_ms: u64, app: &str, title: &str) -> Self {
        Self {
            app: app.to_string(),
            title: title.to_string(),
            ..Self::base(PetEventKind::AppSwitch, at_ms)
        }
    }

    pub fn ocr_change(at_ms: u64, ocr: &str) -> Self {
        Self {
            ocr: ocr.to_string(),
            ..Self::base(PetEventKind::OcrChange, at_ms)
        }
    }

    pub fn touch_combo(at_ms: u64, count: u32) -> Self {
        Self {
            touch_count: count,
            ..Self::base(PetEventKind::TouchCombo, at_ms)
        }
    }

    pub fn build_done(at_ms: u64, note: &str) -> Self {
        Self {
            note: note.to_string(),
            ..Self::base(PetEventKind::BuildDone, at_ms)
        }
    }

    pub fn idle_threshold(at_ms: u64, idle_ms: u64) -> Self {
        Self {
            idle_ms,
            ..Self::base(PetEventKind::IdleThreshold, at_ms)
        }
    }
}

/// 一份「当前状态」的差分快照（窗口内事件折叠后的结果）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeltaSnapshot {
    pub idle_ms: u64,
    /// 上一个应用（上一次已发送快照的 `app_to`；没有就是空串）。
    pub app_from: String,
    /// 当前应用（窗口里最后一次 `AppSwitch`）。
    pub app_to: String,
    pub app_title: String,
    /// 窗口里最后一次 OCR 文本。
    pub ocr: String,
    /// 窗口内最大连击触摸次数。
    pub touch_count: u32,
    /// 窗口里的构建完成备注（可选）。
    pub build_note: String,
}

/// 放行 `[DELTA]` 的原因（顺序即优先级）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlushReason {
    AppSwitch,
    OcrDiff,
    TouchCombo,
    IdleThreshold,
    BuildDone,
}

impl FlushReason {
    pub fn as_str(self) -> &'static str {
        match self {
            FlushReason::AppSwitch => "app_switch",
            FlushReason::OcrDiff => "ocr_diff",
            FlushReason::TouchCombo => "touch_combo",
            FlushReason::IdleThreshold => "idle_threshold",
            FlushReason::BuildDone => "build_done",
        }
    }
}

/// 字符二元组（bigram）集合：CJK 与英文都适用，不用分词。
fn bigrams(text: &str) -> Vec<(char, char)> {
    let chars: Vec<char> = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    if chars.len() < 2 {
        return chars.into_iter().map(|ch| (ch, '\0')).collect();
    }
    chars
        .windows(2)
        .map(|pair| (pair[0], pair[1]))
        .collect()
}

/// OCR 文本变化率：bigram 集合的 Jaccard 距离（0.0 = 完全相同，1.0 = 毫无交集）。
///
/// 两边都空（没有可比内容）时返回 0.0 —— 没有变化就不该吵人。
pub fn ocr_change_ratio(previous: &str, next: &str) -> f64 {
    let prev = bigrams(previous);
    let curr = bigrams(next);
    if prev.is_empty() && curr.is_empty() {
        return 0.0;
    }
    let mut left: Vec<(char, char)> = prev.clone();
    left.sort_unstable();
    left.dedup();
    let mut right: Vec<(char, char)> = curr.clone();
    right.sort_unstable();
    right.dedup();
    let inter = left.iter().filter(|gram| right.contains(*gram)).count();
    let union = left.len() + right.len() - inter;
    if union == 0 {
        return 0.0;
    }
    1.0 - (inter as f64 / union as f64)
}

/// 显著度门控：对比上一次已发送快照，只有满足下列之一才放行。
///
/// · 应用切换（进程名或窗口标题变了）；
/// · OCR 文本变化率 > [`OCR_CHANGE_RATIO`]（35%）；
/// · 连续触摸达到 [`TOUCH_COMBO_THRESHOLD`]；
/// · 久坐阈值（空闲跨过 [`IDLE_SIT_THRESHOLD_MS`]）。
///
/// 返回 `None` 表示「无实质变化」—— 调用方把事件本地合并丢弃，不发请求。
pub fn should_flush_delta(
    last_sent: Option<&DeltaSnapshot>,
    next: &DeltaSnapshot,
) -> Option<FlushReason> {
    let baseline = last_sent.cloned().unwrap_or_default();
    if !next.app_to.is_empty()
        && (next.app_to != baseline.app_to || next.app_title != baseline.app_title)
    {
        return Some(FlushReason::AppSwitch);
    }
    if !next.ocr.is_empty() && ocr_change_ratio(&baseline.ocr, &next.ocr) > OCR_CHANGE_RATIO {
        return Some(FlushReason::OcrDiff);
    }
    if next.touch_count >= TOUCH_COMBO_THRESHOLD && next.touch_count != baseline.touch_count {
        return Some(FlushReason::TouchCombo);
    }
    if next.idle_ms >= IDLE_SIT_THRESHOLD_MS && baseline.idle_ms < IDLE_SIT_THRESHOLD_MS {
        return Some(FlushReason::IdleThreshold);
    }
    if !next.build_note.is_empty() && next.build_note != baseline.build_note {
        return Some(FlushReason::BuildDone);
    }
    None
}

/// 把 `idle_ms` 折成 `3m` / `2h05m` 这样的短串（快照头部用）。
pub fn format_idle(idle_ms: u64) -> String {
    let minutes = idle_ms / 60_000;
    if minutes < 60 {
        format!("{minutes}m")
    } else {
        format!("{}h{:02}m", minutes / 60, minutes % 60)
    }
}

/// 按**字符**截断（绝不切坏中文），超长时把最后一个字符换成 `…`。
pub fn clamp_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// 结构化差分快照：只输出**变化**的字段，严格 ≤ [`DELTA_MAX_CHARS`] 字符。
///
/// 形状：
/// ```text
/// [DELTA idle=3m]
/// app: Code.exe -> Chrome.exe ("GitHub - Lunac")
/// ocr_diff: "…"
/// touch: none
/// ```
pub fn format_delta_snapshot(
    last_sent: Option<&DeltaSnapshot>,
    next: &DeltaSnapshot,
    reason: FlushReason,
) -> String {
    let baseline = last_sent.cloned().unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "[DELTA idle={} reason={}]",
        format_idle(next.idle_ms),
        reason.as_str()
    ));
    if reason == FlushReason::AppSwitch {
        let from = if baseline.app_to.is_empty() {
            "-".to_string()
        } else {
            baseline.app_to.clone()
        };
        let mut line = format!("app: {from} -> {}", next.app_to);
        if !next.app_title.is_empty() {
            line.push_str(&format!(" ({:?})", clamp_chars(&next.app_title, 40)));
        }
        lines.push(line);
    }
    if reason == FlushReason::OcrDiff {
        lines.push(format!(
            "ocr_diff: {:?}",
            clamp_chars(&next.ocr, 120)
        ));
    }
    if reason == FlushReason::BuildDone {
        lines.push(format!("build: {:?}", clamp_chars(&next.build_note, 80)));
    }
    if reason == FlushReason::IdleThreshold {
        lines.push(format!("idle_sit: {}", format_idle(next.idle_ms)));
    }
    lines.push(if next.touch_count >= TOUCH_COMBO_THRESHOLD {
        format!("touch: x{}", next.touch_count)
    } else {
        "touch: none".to_string()
    });
    clamp_chars(&lines.join("\n"), DELTA_MAX_CHARS)
}

/// `[SKIP]` 退避状态机：2m → 4m → 8m（上限 8m）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackoffState {
    current_ms: u64,
    consecutive: u32,
}

impl BackoffState {
    /// const 构造（静态 `Mutex` 里要常量初始化）。
    pub const fn new() -> Self {
        Self {
            current_ms: 0,
            consecutive: 0,
        }
    }

    pub fn current_ms(&self) -> u64 {
        self.current_ms
    }

    pub fn consecutive(&self) -> u32 {
        self.consecutive
    }

    /// 记一次 `[SKIP]`：第一次进 2m，之后翻倍，封顶 [`SKIP_BACKOFF_MAX_MS`]。
    /// 返回新的退避毫秒数。
    pub fn note_skip(&mut self) -> u64 {
        let next = if self.current_ms == 0 {
            SKIP_BACKOFF_BASE_MS
        } else {
            self.current_ms.saturating_mul(2)
        };
        self.current_ms = next.min(SKIP_BACKOFF_MAX_MS);
        self.consecutive = self.consecutive.saturating_add(1);
        self.current_ms
    }

    /// 用户手动发话后复位（退避清零、连跳计数清零）。
    pub fn reset(&mut self) {
        self.current_ms = 0;
        self.consecutive = 0;
    }
}

/// 桌宠输出的一等分类：`[SKIP]` 与只带表演标签的静默输出都是合法结局。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PetOutputKind {
    /// 显式 `[SKIP]`（或空输出）。
    Skip,
    /// 只有表演标签（`[motion:…]` / `[hotkey:…]` / `[param:…]`），没有正文。
    PerformOnly,
    /// 普通闲聊。
    Chat,
    /// 关心型主动反应（提醒休息之类）。
    ProactiveCare,
    /// 结尾在问用户（要不要 / 还是 / 问号）。
    AskBranch,
}

/// 模型是否显式选择了静默。
pub fn is_skip_output(text: &str) -> bool {
    let upper = text.to_ascii_uppercase();
    upper.contains("[SKIP]") || upper.contains("[ SKIP ]")
}

/// 剥掉 `[motion:…]` / `[hotkey:…]` / `[param:…]` 表演标签，返回 (正文, 是否有标签)。
pub fn strip_perform_tags(text: &str) -> (String, bool) {
    let mut body = String::new();
    let mut has_tag = false;
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        body.push_str(&rest[..open]);
        let tail = &rest[open..];
        let Some(close) = tail.find(']') else {
            body.push_str(tail);
            rest = "";
            break;
        };
        let inner = tail[1..close].trim();
        let lower = inner.to_ascii_lowercase();
        let is_perf = ["motion", "hotkey", "param"]
            .iter()
            .any(|name| lower.starts_with(name));
        if is_perf {
            has_tag = true;
        } else {
            body.push_str(&tail[..=close]);
        }
        rest = &tail[close + 1..];
    }
    body.push_str(rest);
    (body.trim().to_string(), has_tag)
}

/// 输出分类：把一段回复归到 [`PetOutputKind`]。
pub fn classify_output(text: &str) -> PetOutputKind {
    if is_skip_output(text) {
        return PetOutputKind::Skip;
    }
    let (body, has_tag) = strip_perform_tags(text);
    if body.is_empty() {
        return if has_tag {
            PetOutputKind::PerformOnly
        } else {
            PetOutputKind::Skip
        };
    }
    let ask_words = ["？", "?", "要不要", "还是", "你想"];
    if ask_words.iter().any(|word| body.contains(word)) {
        return PetOutputKind::AskBranch;
    }
    let care_words = ["休息", "累了", "喝口水", "久坐", "歇一会", "放松"];
    if care_words.iter().any(|word| body.contains(word)) {
        return PetOutputKind::ProactiveCare;
    }
    PetOutputKind::Chat
}

/// 本地内存环形事件队列（定长 30 条 / 5 分钟窗，0 LLM 消耗）。
#[derive(Debug, Default)]
pub struct EventRing {
    events: VecDeque<PetEvent>,
    last_sent: Option<DeltaSnapshot>,
    backoff: BackoffState,
}

impl EventRing {
    /// const 构造：静态 `Mutex<EventRing>` 靠它初始化。
    pub const fn new() -> Self {
        Self {
            events: VecDeque::new(),
            last_sent: None,
            backoff: BackoffState::new(),
        }
    }

    /// 入队一条事件：先按时间窗淘汰过期项，再按 [`EVENT_RING_CAP`] 掐掉最老的。
    pub fn push(&mut self, event: PetEvent) -> bool {
        let cutoff = event.at_ms.saturating_sub(EVENT_RING_WINDOW_MS);
        while let Some(front) = self.events.front() {
            if front.at_ms < cutoff {
                self.events.pop_front();
            } else {
                break;
            }
        }
        self.events.push_back(event);
        while self.events.len() > EVENT_RING_CAP {
            self.events.pop_front();
        }
        true
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn events(&self) -> impl Iterator<Item = &PetEvent> {
        self.events.iter()
    }

    pub fn last_sent(&self) -> Option<&DeltaSnapshot> {
        self.last_sent.as_ref()
    }

    pub fn backoff(&self) -> &BackoffState {
        &self.backoff
    }

    /// 记一次 `[SKIP]`：退避拉长（2m → 4m → 8m）。清空窗口里的事件 ——
    /// 既然模型说不用打扰，这批事件就该本地丢弃而不是留着下次翻旧账。
    pub fn note_skip(&mut self) -> u64 {
        self.events.clear();
        self.backoff.note_skip()
    }

    /// 用户手动发话：退避复位，`[SKIP]` 的连跳链断掉。
    pub fn reset_backoff(&mut self) {
        self.backoff.reset();
    }

    /// 把窗口里的原始事件折叠成一份差分快照。窗口空时返回 `None`。
    pub fn snapshot(&self) -> Option<DeltaSnapshot> {
        if self.events.is_empty() {
            return None;
        }
        let mut snap = DeltaSnapshot {
            app_from: self
                .last_sent
                .as_ref()
                .map(|sent| sent.app_to.clone())
                .unwrap_or_default(),
            ..DeltaSnapshot::default()
        };
        for event in &self.events {
            match event.kind {
                PetEventKind::AppSwitch => {
                    if !event.app.is_empty() {
                        snap.app_to = event.app.clone();
                        snap.app_title = event.title.clone();
                    }
                }
                PetEventKind::OcrChange => snap.ocr = event.ocr.clone(),
                PetEventKind::TouchCombo => {
                    snap.touch_count = snap.touch_count.max(event.touch_count);
                }
                PetEventKind::BuildDone => snap.build_note = event.note.clone(),
                PetEventKind::IdleThreshold => snap.idle_ms = event.idle_ms,
            }
        }
        if snap.idle_ms == 0 {
            if let Some(sent) = &self.last_sent {
                snap.idle_ms = sent.idle_ms;
            }
        }
        Some(snap)
    }

    /// 显著度门控 + 组装 `[DELTA]`：放行时返回 `Some((reason, delta_text))`
    /// 并记下本次快照；无实质变化时返回 `None`（事件在本地合并丢弃）。
    pub fn gate(&mut self) -> Option<(FlushReason, String)> {
        let next = self.snapshot()?;
        let reason = should_flush_delta(self.last_sent.as_ref(), &next)?;
        let text = format_delta_snapshot(self.last_sent.as_ref(), &next, reason);
        // 应用切换后 `app_from` 由上一次快照决定；先把基线接上再存本次。
        let mut stored = next;
        if stored.app_from.is_empty() {
            stored.app_from = self
                .last_sent
                .as_ref()
                .map(|sent| sent.app_to.clone())
                .unwrap_or_default();
        }
        self.last_sent = Some(stored);
        self.events.clear();
        Some((reason, text))
    }

    /// 没有实质变化时的本地合并：只留最后一条同类事件，其余丢弃。
    pub fn coalesce(&mut self) {
        let mut merged: Vec<PetEvent> = Vec::new();
        for event in self.events.drain(..) {
            if let Some(existing) = merged.iter_mut().find(|item| item.kind == event.kind) {
                *existing = event;
            } else {
                merged.push(event);
            }
        }
        self.events = merged.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(index: u32) -> DeltaSnapshot {
        DeltaSnapshot {
            idle_ms: 3 * 60 * 1000,
            app_from: "Code.exe".to_string(),
            app_to: format!("app{index}.exe"),
            app_title: String::new(),
            ocr: String::new(),
            touch_count: 0,
            build_note: String::new(),
        }
    }

    #[test]
    fn ring_caps_at_thirty_events_and_keeps_newest() {
        let mut ring = EventRing::new();
        for index in 0..45u32 {
            ring.push(PetEvent::touch_combo(1_000 + u64::from(index), index));
        }
        assert_eq!(ring.len(), EVENT_RING_CAP);
        let first = ring.events().next().expect("non-empty");
        assert_eq!(first.touch_count, 15, "最老的 15 条必须被掐掉");
        let last = ring.events().last().expect("non-empty");
        assert_eq!(last.touch_count, 44);
    }

    #[test]
    fn ring_drops_events_older_than_five_minutes() {
        let mut ring = EventRing::new();
        ring.push(PetEvent::app_switch(1_000, "Code.exe", "main.rs"));
        ring.push(PetEvent::app_switch(1_000 + EVENT_RING_WINDOW_MS + 1, "Chrome.exe", "x"));
        assert_eq!(ring.len(), 1, "过期事件在入队时就被淘汰");
        assert_eq!(ring.events().next().unwrap().app, "Chrome.exe");
    }

    #[test]
    fn ocr_gate_requires_more_than_35_percent_change() {
        let last = DeltaSnapshot {
            app_to: "Code.exe".to_string(),
            ocr: "这是一段关于编译错误的日志文本".to_string(),
            ..DeltaSnapshot::default()
        };
        // 只改一个字符：变化率远低于 35% ⇒ 不放行。
        let tiny = DeltaSnapshot {
            ocr: "这是一段关于编译错误的日志文本!".to_string(),
            ..last.clone()
        };
        assert!(
            ocr_change_ratio(&last.ocr, &tiny.ocr) <= OCR_CHANGE_RATIO,
            "ratio={}",
            ocr_change_ratio(&last.ocr, &tiny.ocr)
        );
        assert_eq!(should_flush_delta(Some(&last), &tiny), None);
        // 完全换成另一段文本：变化率 1.0 ⇒ 放行 OcrDiff。
        let big = DeltaSnapshot {
            ocr: "完全不同的另一段屏幕内容 hello world".to_string(),
            ..last.clone()
        };
        assert!(ocr_change_ratio(&last.ocr, &big.ocr) > OCR_CHANGE_RATIO);
        assert_eq!(
            should_flush_delta(Some(&last), &big),
            Some(FlushReason::OcrDiff)
        );
    }

    #[test]
    fn app_switch_and_touch_combo_and_idle_gate() {
        let baseline = sample(1);
        let switched = sample(2);
        assert_eq!(
            should_flush_delta(Some(&baseline), &switched),
            Some(FlushReason::AppSwitch)
        );
        let touch = DeltaSnapshot {
            touch_count: TOUCH_COMBO_THRESHOLD,
            ..baseline.clone()
        };
        assert_eq!(
            should_flush_delta(Some(&baseline), &touch),
            Some(FlushReason::TouchCombo)
        );
        let idle = DeltaSnapshot {
            idle_ms: IDLE_SIT_THRESHOLD_MS + 1_000,
            ..baseline.clone()
        };
        assert_eq!(
            should_flush_delta(Some(&baseline), &idle),
            Some(FlushReason::IdleThreshold)
        );
        // 一模一样的快照 ⇒ 无实质变化，本地合并丢弃。
        assert_eq!(should_flush_delta(Some(&baseline), &baseline), None);
    }

    #[test]
    fn delta_snapshot_is_clamped_to_two_hundred_chars() {
        let last = DeltaSnapshot {
            app_to: "Code.exe".to_string(),
            ..DeltaSnapshot::default()
        };
        let next = DeltaSnapshot {
            idle_ms: 3 * 60 * 1000,
            app_from: "Code.exe".to_string(),
            app_to: "Chrome.exe".to_string(),
            app_title: "GitHub - Lunac - 很长很长很长的窗口标题".repeat(3),
            ocr: String::new(),
            touch_count: 0,
            build_note: String::new(),
        };
        let text = format_delta_snapshot(Some(&last), &next, FlushReason::AppSwitch);
        assert!(text.chars().count() <= DELTA_MAX_CHARS, "len={}", text.chars().count());
        assert!(text.starts_with("[DELTA idle=3m"));
        assert!(text.contains("Code.exe -> Chrome.exe"));
        assert!(text.contains("touch: none"));

        let huge = DeltaSnapshot {
            ocr: "巨量文本".repeat(200),
            ..last.clone()
        };
        let ocr_text = format_delta_snapshot(Some(&last), &huge, FlushReason::OcrDiff);
        assert!(
            ocr_text.chars().count() <= DELTA_MAX_CHARS,
            "len={}",
            ocr_text.chars().count()
        );
        assert!(ocr_text.contains("ocr_diff:"));
    }

    #[test]
    fn skip_backoff_doubles_from_two_to_four_to_eight_and_resets() {
        let mut state = BackoffState::default();
        assert_eq!(state.note_skip(), 2 * 60 * 1000);
        assert_eq!(state.note_skip(), 4 * 60 * 1000);
        assert_eq!(state.note_skip(), 8 * 60 * 1000);
        assert_eq!(state.note_skip(), SKIP_BACKOFF_MAX_MS, "封顶 8 分钟");
        assert_eq!(state.consecutive(), 4);
        state.reset();
        assert_eq!(state.current_ms(), 0);
        assert_eq!(state.note_skip(), SKIP_BACKOFF_BASE_MS, "复位后从 2m 重新开始");
    }

    #[test]
    fn ring_skip_clears_window_and_gate_returns_delta() {
        let mut ring = EventRing::new();
        ring.push(PetEvent::app_switch(1_000, "Code.exe", "main.rs"));
        let (first_reason, first_delta) = ring.gate().expect("首次事件必须放行");
        assert_eq!(first_reason, FlushReason::AppSwitch);
        assert!(first_delta.contains("Code.exe"), "{first_delta}");
        ring.push(PetEvent::app_switch(2_000, "Chrome.exe", "GitHub"));
        let (reason, delta) = ring.gate().expect("应用切换必须放行");
        assert_eq!(reason, FlushReason::AppSwitch);
        assert!(delta.contains("Code.exe -> Chrome.exe"));
        assert!(ring.is_empty(), "放行后窗口清空");
        // 同样的事件重复推送 ⇒ 没有实质变化，不放行。
        ring.push(PetEvent::app_switch(3_000, "Chrome.exe", "GitHub"));
        assert_eq!(ring.gate(), None);
        ring.coalesce();
        assert_eq!(ring.len(), 1);
        // `[SKIP]` 清空窗口并拉长退避。
        assert_eq!(ring.note_skip(), SKIP_BACKOFF_BASE_MS);
        assert!(ring.is_empty());
        assert_eq!(ring.note_skip(), 2 * SKIP_BACKOFF_BASE_MS);
        ring.reset_backoff();
        assert_eq!(ring.backoff().current_ms(), 0);
    }

    #[test]
    fn output_classification_covers_skip_perform_only_and_branches() {
        assert_eq!(classify_output("[SKIP]"), PetOutputKind::Skip);
        assert_eq!(classify_output("  [skip]  "), PetOutputKind::Skip);
        assert!(is_skip_output("好呀 [SKIP]"));
        assert_eq!(
            classify_output("[motion:idle] [param:ParamMouthForm=0.5]"),
            PetOutputKind::PerformOnly
        );
        assert_eq!(classify_output("   "), PetOutputKind::Skip);
        assert_eq!(classify_output("你回来啦"), PetOutputKind::Chat);
        assert_eq!(
            classify_output("写完了，你要不要看一下？"),
            PetOutputKind::AskBranch
        );
        assert_eq!(
            classify_output("坐了很久了，起来休息一下吧 [motion:idle]"),
            PetOutputKind::ProactiveCare
        );
        let (body, tagged) = strip_perform_tags("嗯 [hotkey:ctrl+n] 好");
        assert!(tagged);
        assert_eq!(body, "嗯  好");
    }

    #[test]
    fn idle_formats_in_minutes_and_hours() {
        assert_eq!(format_idle(3 * 60 * 1000), "3m");
        assert_eq!(format_idle(125 * 60 * 1000), "2h05m");
        assert_eq!(clamp_chars("一二三四五", 3), "一二…");
    }
}
