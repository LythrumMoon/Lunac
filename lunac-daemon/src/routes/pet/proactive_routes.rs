//! 主动反应类路由：主动搭话状态/事件/测试/可见性、视觉上下文捕获与 OCR、
//! 人格段落与人格提示词自举建议池。

use super::*;

// ── proactive / voice / persona ─────────────────────────────────

pub(super) fn merge_patch(target: &mut Map<String, Value>, patch: &Map<String, Value>) {
    merge_object(target, patch);
}

/// Map Electron's second-based keys onto the v-2 minute-based config (and keep
/// both in the merged object so neither UI loses its fields).
pub(super) fn proactive_aliases(value: &mut Value) {
    let Some(map) = value.as_object_mut() else {
        return;
    };
    if !map.contains_key("intervalSec") {
        if let Some(minutes) = map.get("intervalMin").and_then(Value::as_u64) {
            map.insert("intervalSec".to_string(), json!(minutes * 60));
        }
    }
    if !map.contains_key("pollSec") {
        if let Some(seconds) = map.get("screenPollSec").cloned() {
            map.insert("pollSec".to_string(), seconds);
        }
    }
    if !map.contains_key("gapSec") {
        if let Some(seconds) = map.get("screenMinGapSec").cloned() {
            map.insert("gapSec".to_string(), seconds);
        }
    }
    if !map.contains_key("diffThreshold") {
        if let Some(diff) = map.get("screenDiff").and_then(Value::as_f64) {
            map.insert("diffThreshold".to_string(), json!(diff / 100.0));
        }
    }
}

pub(super) fn proactive_get(root: &Path) -> Response {
    let state = load_state(root);
    Response::ok(json!({
        "ok": true,
        "proactive": state.get("proactive").cloned().unwrap_or(Value::Null),
    }))
}

pub(super) fn proactive_post(root: &Path, body: &[u8]) -> Response {
    let patch = match request_object(body) {
        Ok(map) => map,
        Err(response) => return response,
    };
    let patch_value = Value::Object(patch.clone());
    let mut state = load_state(root);
    let current = state.get("proactive").cloned();
    let normalized = pet::normalize_proactive(current.as_ref(), Some(&patch_value));

    let mut merged = current.unwrap_or_else(|| json!({}));
    if !merged.is_object() {
        merged = json!({});
    }
    if let Some(map) = merged.as_object_mut() {
        merge_patch(map, &patch);
    }
    if let (Some(map), Some(normalized_map)) = (merged.as_object_mut(), normalized.as_object()) {
        merge_patch(map, normalized_map);
    }
    proactive_aliases(&mut merged);

    if let Some(map) = state.as_object_mut() {
        map.insert("proactive".to_string(), merged.clone());
    }
    if let Err(error) = save_state(root, &state) {
        return Response::error("500 Internal Server Error", error);
    }

    // Keep the canonical PetConfig in sync so the display window applies it.
    let mut cfg = pet::load_config(root);
    cfg.extra.insert("proactive".to_string(), merged.clone());
    if let Err(error) = pet::save_config(root, &cfg) {
        return Response::error("500 Internal Server Error", error);
    }

    // Batch 21：把用户开关与节流同步进主动搭话引擎（进程内）。`cooldownSecs` 缺省时
    // 引擎保持自己的默认值（300s），落盘那份 `intervalSec` 仍归 v1 语义。
    if let Some(enabled) = merged.get("enabled").and_then(Value::as_bool) {
        lunac_core::pet_proactive::set_enabled(enabled);
    }
    if let Some(secs) = merged.get("cooldownSecs").and_then(Value::as_u64) {
        lunac_core::pet_proactive::set_cooldown_secs(secs);
    }
    // Slice H1a：免打扰与分场景开关同步进引擎（进程内，不落盘）。
    sync_proactive_flags(&merged);
    // 切片 1：这一次点击就是最新的用户意图，后面不许再被盘上旧值回灌覆盖。
    mark_proactive_hydrated();

    // 切片 1：顺带回包引擎的实时状态 —— 前端切开关 / 换频次后立刻拿到最新
    // `nextTriggerInSecs` / `cooldownSecs` / `enabled` / `lastFiredAt`，不用等轮询。
    Response::ok(json!({
        "ok": true,
        "proactive": merged,
        "live": json_value(lunac_core::pet_proactive::status_json()),
    }))
}

// ── 主动搭话引擎（Batch 21）───────────────────────────────────────
//
// 三个路由都只读写进程内那张事件表（`lunac_core::pet_proactive`），**不落盘** ——
// 主动搭话是「这一次运行里发生了什么」的短期记忆。`proactive_post` 会把用户的
// `enabled` / `cooldownSecs` 同步进引擎，在那之前引擎用默认值（开 + 300s）。

/// `GET /api/pet/proactive/events` — 最近事件 + 剩余冷却 + pending 标志。
pub(super) fn proactive_events(root: &Path) -> Response {
    hydrate_proactive_from_disk(root);
    let mut payload = json_value(lunac_core::pet_proactive::status_json());
    // 补充点 #2：告诉控制台倒计时被什么挡住了（否则它只能干卡在 00:00）。
    let dnd_enabled = payload.get("dnd").and_then(Value::as_bool).unwrap_or(false);
    if let Some(map) = payload.as_object_mut() {
        map.insert(
            "blockedReason".to_string(),
            match proactive_blocked_reason(dnd_enabled) {
                Some(reason) => json!(reason),
                None => Value::Null,
            },
        );
    }
    Response::ok(payload)
}

/// 补充点 #2：主动搭话当前被谁拦住（`None` = 没被拦，倒计时照常走）。
///
///   · `typing`：用户正在高频输入 —— 与 `proactive_drain` 用同一个 1500ms 闸，
///     保证「倒计时显示输入避让中」和「drain 真的不消费事件」是同一口径；
///   · `dnd`：勿扰开关开着且系统正处于全屏 / 专注态 —— 判据与引擎里
///     `pet_proactive` 静默延后的那条完全一致（`dnd && affect.dnd >= 0.9`）。
pub(super) fn proactive_blocked_reason(dnd_enabled: bool) -> Option<&'static str> {
    if lunac_core::pet_perception::is_user_actively_typing(1500) {
        return Some("typing");
    }
    if dnd_enabled && lunac_core::pet_perception::affect_snapshot().dnd >= 0.9 {
        return Some("dnd");
    }
    None
}

/// `POST /api/pet/proactive/test` — 立刻触发一条 `test` 事件（绕开冷却）。
///
/// 返回事件本体，控制台拿到后直接 `dispatchPetMessage({ type: "say", … })`
/// 投到气泡上 —— 端到端测通「事件引擎 → 控制台 → 桌宠窗」。
pub(super) fn proactive_test(body: &[u8]) -> Response {
    let payload = body_json(body).unwrap_or_else(|_| json!({}));
    let summary = payload
        .get("summary")
        .or_else(|| payload.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("");
    match lunac_core::pet_proactive::record_event("test", summary) {
        Some(event) => Response::ok(json!({ "ok": true, "event": event.to_json() })),
        // `test` 绕开「关闭」与「冷却」两道闸，理论上到不了这里；真到了就如实报，
        // 别假装成功让控制台 dispatch 一条不存在的消息。
        None => Response::ok(json!({ "ok": false, "error": "主动搭话引擎没有响应" })),
    }
}

/// `POST /api/pet/proactive/drain` — 取走尚未投递的事件（并标记已投递）。
///
/// Slice B1：同时带回活体感知的三项旁路数据 —— 0 Token 视线轻瞥目标、键鼠活跃
/// 判定、情感调制快照。原有 `ok` / `events` 字段一字不动。
pub(super) fn proactive_drain(root: &Path) -> Response {
    // 切片 1：没经过 `main.rs` 的场景（单测 / 热切换）首次读取前也要先把盘上的
    // 频次 / 开关回灌进引擎，否则重启后冷却会退回默认 300s。
    hydrate_proactive_from_disk(root);
    // Slice H1a：当前激活人格若在 `config/pet/personas.json` 里配了 `idleLines`，
    // 取事件之前先把它同步进引擎 —— 换人格后待机台词立刻跟着换。
    if let Some(lines) = active_persona_idle_lines(root) {
        lunac_core::pet_proactive::set_custom_idle_lines(lines);
    }
    // Slice X1：先在**消费之前**判打字心流。打过字时不能再调 `drain_or_idle_json()`：
    // 它会把已到期的真实事件/心跳直接标记为已投递并重置 `last_fired_at`，
    // 事件就这样被下游的 `typingActive` 静静吞掉，停手后还得再等一整轮冷却。
    let typing_active = lunac_core::pet_perception::is_user_actively_typing(1500);
    let mut payload = if typing_active {
        // 只放行手动「测试主动搭话」事件；其余一律原样留在队列里，下一轮再产出。
        let status = json_value(lunac_core::pet_proactive::status_json());
        let pending: Vec<Value> = status
            .get("events")
            .and_then(Value::as_array)
            .map(|events| {
                events
                    .iter()
                    .filter(|event| event.get("delivered").and_then(Value::as_bool) == Some(false))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let only_test = !pending.is_empty()
            && pending
                .iter()
                .all(|event| event.get("kind").and_then(Value::as_str) == Some("test"));
        if only_test {
            json_value(lunac_core::pet_proactive::drain_json())
        } else {
            json!({ "ok": true, "events": Vec::<Value>::new() })
        }
    } else {
        json_value(lunac_core::pet_proactive::drain_or_idle_json())
    };
    if let Some(map) = payload.as_object_mut() {
        // 切片 1：覆层圈选开关（`proactive.overlayHighlight`，缺省开）随载荷回给主进程 ——
        // 主进程据此决定要不要真的画那一圈，关着就一个框也不画。
        let overlay_enabled = load_state(root)
            .get("proactive")
            .and_then(|proactive| proactive.get("overlayHighlight"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        map.insert("overlayEnabled".to_string(), json!(overlay_enabled));
        let glance = match lunac_core::pet_perception::take_pending_glance() {
            Some(command) => command.to_json(),
            None => Value::Null,
        };
        map.insert("glance".to_string(), glance);
        map.insert("typingActive".to_string(), json!(typing_active));
        map.insert(
            "affect".to_string(),
            lunac_core::pet_perception::affect_snapshot().to_json(),
        );
    }
    Response::ok(payload)
}

/// `POST /api/pet/proactive/visibility` — 桌宠窗口可见性开关（Slice B1）。
///
/// 只有 `visible && proactive.enabled` 时后台感知才工作；隐藏即刻深度休眠。
pub(super) fn proactive_visibility(body: &[u8]) -> Response {
    let payload = body_json(body).unwrap_or_else(|_| json!({}));
    let visible = payload
        .get("visible")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    lunac_core::pet_perception::set_pet_visible(visible);
    if visible {
        lunac_core::pet_perception::ensure_started();
    }
    Response::ok(json!({ "ok": true, "visible": visible }))
}

/// 把 `proactive` 段里的 `dnd` / `scenes` 同步进进程内主动搭话引擎（Slice H1a）。
///
/// `dnd` 只认 bool；`scenes` 只收值为 bool 的键 —— 其余类型一律忽略，别让一份
/// 手改坏的配置把引擎写脏。
pub(super) fn sync_proactive_flags(value: &Value) {
    if let Some(dnd) = value.get("dnd").and_then(Value::as_bool) {
        lunac_core::pet_proactive::set_dnd(dnd);
        // Slice S1a：专注模式是纯用户开关，感知引擎的勿扰闸与它同源。
        lunac_core::pet_perception::set_focus_dnd_enabled(dnd);
    }
    if let Some(map) = value.get("scenes").and_then(Value::as_object) {
        let scenes: std::collections::HashMap<String, bool> = map
            .iter()
            .filter_map(|(key, flag)| flag.as_bool().map(|on| (key.clone(), on)))
            .collect();
        lunac_core::pet_proactive::set_scenes(scenes);
    }
}

/// 切片 1：进程内引擎是否已经拿到过「权威值」（启动回灌或用户显式下发）。
///
/// 只做一次性闸门：懒回灌不许把 `proactive_post` / `POST config` 刚写进去的
/// 用户意图再盖回盘上那份旧值。
pub(super) static PROACTIVE_HYDRATED: AtomicBool = AtomicBool::new(false);

pub(super) fn mark_proactive_hydrated() {
    PROACTIVE_HYDRATED.store(true, Ordering::SeqCst);
}

/// 切片 1：**幂等**回灌 —— 从磁盘把主动反应引擎的开关 / 频次 / 勿扰 / 场景
/// 触发器同步进进程内引擎。daemon 重启后引擎是默认值（开 + 300s），用户选的
/// 「频繁 (2 分钟)」若不回灌，倒计时就会显示成 5 分钟那一档。
///
/// 只在未初始化时真的读盘；`main.rs` 启动时调它，`proactive_events` /
/// `proactive_drain` 也会懒调一次兜底（单测 / 热切换不经过 `main.rs`）。
pub fn hydrate_proactive_from_disk(root: &Path) {
    if PROACTIVE_HYDRATED.swap(true, Ordering::SeqCst) {
        return;
    }
    apply_proactive_from_disk(root);
    // Slice S1a：回灌时把盘上的 `proactive.dnd` 同步给感知引擎的专注勿扰开关
    // （缺字段时保持引擎当前值，与 `sync_proactive_flags` 同口径）。
    if let Some(dnd) = pet::load_config(root)
        .extra
        .get("proactive")
        .and_then(|value| value.get("dnd"))
        .and_then(Value::as_bool)
    {
        lunac_core::pet_perception::set_focus_dnd_enabled(dnd);
    }
}

/// 读盘上的 `pet-state.json` **原始文本**（不叠加默认值）—— 只看盘上真有的字段，
/// 免得把 `default_state()` 里的 `enabled: false` 当成用户的选择。
pub(super) fn read_raw_state(root: &Path) -> Option<Value> {
    let text = read_state_text(root)?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value.is_object().then_some(value)
}

/// 回灌本体：canonical `lunac.pet.v1.json` 的 `proactive` 段优先，旧
/// `pet-state.json` 的 `proactive` 段补缺，最后用顶层 `proactiveCooldownSecs` /
/// `proactiveEnabled` 兜底。缺字段一律**不动**引擎当前值。
pub(super) fn apply_proactive_from_disk(root: &Path) {
    let cfg = pet::load_config(root);
    let canonical = cfg
        .extra
        .get("proactive")
        .filter(|value| value.is_object())
        .cloned();
    let legacy = read_raw_state(root)
        .and_then(|state| state.get("proactive").cloned())
        .filter(|value| value.is_object());
    let pick = |key: &str| -> Option<Value> {
        canonical
            .as_ref()
            .and_then(|value| value.get(key))
            .or_else(|| legacy.as_ref().and_then(|value| value.get(key)))
            .cloned()
    };
    let enabled = pick("enabled")
        .and_then(|value| value.as_bool())
        .or_else(|| cfg.extra.get("proactiveEnabled").and_then(Value::as_bool));
    if let Some(enabled) = enabled {
        lunac_core::pet_proactive::set_enabled(enabled);
        if enabled {
            // 主动反应开着就把低功耗感知线程一起拉起来（隐藏态仍深睡）。
            lunac_core::pet_perception::ensure_started();
        }
    }
    let secs = pick("cooldownSecs")
        .and_then(|value| value.as_u64())
        .or_else(|| cfg.extra.get("proactiveCooldownSecs").and_then(Value::as_u64))
        .or_else(|| pick("intervalSec").and_then(|value| value.as_u64()));
    if let Some(secs) = secs {
        lunac_core::pet_proactive::set_cooldown_secs(secs);
    }
    // 勿扰 / 场景触发器：旧 state 段先落，canonical 段后落（后者优先）。
    for source in [legacy.as_ref(), canonical.as_ref()] {
        if let Some(source) = source {
            sync_proactive_flags(source);
        }
    }
}

/// 当前激活桌宠人格自定义的待机台词（`config/pet/personas.json` 的 `idleLines`）。
///
/// 返回 `None` 表示人格库读不到 / 找不到激活人格（此时不动引擎里的台词）；
/// 返回 `Some(vec![])` 表示这个人格没配台词 —— 显式清空，别留着上一个人格的。
pub(super) fn active_persona_idle_lines(root: &Path) -> Option<Vec<String>> {
    let path = root.join("config").join("pet").join("personas.json");
    let raw = std::fs::read_to_string(path).ok()?;
    let store: Value = serde_json::from_str(&raw).ok()?;
    let items = store.get("personas").and_then(Value::as_array)?;
    let state = load_state(root);
    let active = state["persona"]["activePetPersonaId"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    let persona = if active.is_empty() {
        items.first()?
    } else {
        items
            .iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(active.as_str()))?
    };
    let lines: Vec<String> = persona
        .get("idleLines")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(lines)
}

/// `POST /api/pet/persona` — 保存 `persona` 段；激活人格换了就顺手重置 `pet` 槽位。
///
/// 桌宠槽位是常驻进程：人格换了却留着上一轮的上下文 ⇒ 语气、称呼、专属记忆全是
/// 旧人格的。停掉槽位后，下一句会以干净上下文 + 新人格（含新记忆文件）重新开始。
pub(super) fn persona_post(root: &Path, body: &[u8]) -> Response {
    let state = load_state(root);
    let previous = state["persona"]["activePetPersonaId"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    let response = patch_state_section(root, "persona", body);
    let saved = serde_json::from_str::<Value>(&response.body)
        .ok()
        .and_then(|value| value.get("ok").and_then(Value::as_bool))
        .unwrap_or(false);
    let incoming = body_json(body)
        .unwrap_or_else(|_| json!({}))
        .get("activePetPersonaId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if saved && !incoming.is_empty() && incoming != previous {
        // 只有落盘成功、且确实是换了一个人格时才停 —— 重复保存同一个 id 不该打断对话。
        if lunac_core::agent::running_slot(lunac_core::agent::SLOT_PET) {
            lunac_core::agent::stop_slot(lunac_core::agent::SLOT_PET);
        }
    }
    response
}

pub(super) fn patch_state_section(root: &Path, section: &str, body: &[u8]) -> Response {
    let patch = match request_object(body) {
        Ok(map) => map,
        Err(response) => return response,
    };
    let mut state = load_state(root);
    let Some(target) = state.get_mut(section).and_then(Value::as_object_mut) else {
        return Response::error("500 Internal Server Error", "pet state is corrupt");
    };
    merge_patch(target, &patch);
    if let Err(error) = save_state(root, &state) {
        return Response::error("500 Internal Server Error", error);
    }
    Response::ok(json!({ "ok": true, section: state[section].clone() }))
}

// ── 真看屏 ROI WinRT OCR（Slice S1a）──────────────────────────────

/// 单次 ROI 识别摘录的字数上限（按 Unicode 标量计，喂给主动搭话够用且不烧上下文）。
pub(super) const CAPTURE_EXCERPT_MAX_CHARS: usize = 700;
/// ROI 单边像素上限（与 `screenshot_native` 的坏参数护栏同口径）。
pub(super) const CAPTURE_RECT_MAX_SIDE: i64 = 16_384;
/// 大窗口截图裁掉的顶部比例（标题栏 / 菜单栏区域，仅高度足够时才裁）。
const OCR_TOP_CROP_PERCENT: usize = 8;
/// 允许裁顶部的最小截图高度（小窗裁掉标题栏会顺手裁没正文）。
const OCR_TOP_CROP_MIN_HEIGHT: usize = 240;
/// 送 WinRT OCR 前的长边像素上限（等比缩放，大幅降低识别耗时）。
const OCR_MAX_LONG_SIDE: usize = 1600;
/// Track B：送多模态模型的轻量截图长边上限（等比缩放，1024 足够看清画面）。
const VISION_MAX_LONG_SIDE: usize = 1024;
/// Track B：轻量 JPEG 编码质量（~72：看得清又不烧上下文）。
const VISION_JPEG_QUALITY: i32 = 72;

/// 当前 unix 毫秒（建议池条目的 id / createdAtMs 用）。
pub(super) fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// 解析可选 `{ "rect": { "x", "y", "w", "h" } }`：宽高必须同时 `> 0`，
/// 否则返回 `None`（交给 Win32 侧取光标所在显示器）。
pub(super) fn parse_capture_rect_value(value: Option<&Value>) -> Option<(i32, i32, i32, i32)> {
    let rect = value?;
    let coord = |key: &str| rect.get(key).and_then(Value::as_i64).unwrap_or(0);
    let w = coord("w").min(CAPTURE_RECT_MAX_SIDE);
    let h = coord("h").min(CAPTURE_RECT_MAX_SIDE);
    if w <= 0 || h <= 0 {
        return None;
    }
    let clamp_i32 = |raw: i64| raw.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    Some((clamp_i32(coord("x")), clamp_i32(coord("y")), w as i32, h as i32))
}

/// 顶部菜单 / 状态栏的单词级噪点：整行只有一个短 ASCII 词或纯数字百分比，
/// 且出现在整屏 OCR 结果的前段。正文里成句的中文 / 多词行一律保留。
fn is_top_menu_noise(line: &str, index: usize, total: usize) -> bool {
    if !line.is_ascii() {
        return false;
    }
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.len() != 1 {
        return false;
    }
    let compact = tokens[0];
    let chars = compact.chars().count();
    if chars > 16 {
        return false;
    }
    let near_top = index < (total / 3).max(3);
    near_top || chars <= 4
}

/// OCR 行清洗：压缩空白、丢掉纯符号噪点、过滤顶部菜单 / 状态栏的单词级噪点、
/// 行级去重。超出字数上限时优先保留窗口主体中段与底部最新文本行，避免整段预算
/// 被顶部菜单占满。
pub(super) fn clean_ocr_excerpt(lines: &[String]) -> String {
    let mut kept: Vec<String> = Vec::new();
    let total_lines = lines.len();
    for (index, raw) in lines.iter().enumerate() {
        let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() || !line.chars().any(|ch| ch.is_alphanumeric()) {
            continue;
        }
        if kept.iter().any(|existing| existing == &line) {
            continue;
        }
        if is_top_menu_noise(&line, index, total_lines) {
            continue;
        }
        kept.push(line);
    }
    if kept.is_empty() {
        return String::new();
    }
    let full = kept.join("\n");
    if full.chars().count() <= CAPTURE_EXCERPT_MAX_CHARS {
        return full;
    }
    // 超出预算：跳过顶部约四分之一（标题栏 / 菜单 / 工具栏区域），先把底部最新
    // 文本行按预算的三分之二收进来，再用剩余额度补齐中段行，最后恢复原始顺序。
    let skip_top = kept.len() / 4;
    let mut picked: Vec<usize> = Vec::new();
    let mut used = 0usize;
    let bottom_budget = CAPTURE_EXCERPT_MAX_CHARS * 2 / 3;
    for index in (skip_top..kept.len()).rev() {
        let len = kept[index].chars().count() + usize::from(!picked.is_empty());
        if used + len > bottom_budget && !picked.is_empty() {
            break;
        }
        used += len;
        picked.push(index);
    }
    for index in skip_top..kept.len() {
        if picked.contains(&index) {
            continue;
        }
        let len = kept[index].chars().count() + 1;
        if used + len > CAPTURE_EXCERPT_MAX_CHARS {
            break;
        }
        used += len;
        picked.push(index);
    }
    picked.sort_unstable();
    picked
        .iter()
        .map(|index| kept[*index].as_str())
        .collect::<Vec<_>>()
        .join("\n")
        .chars()
        .take(CAPTURE_EXCERPT_MAX_CHARS)
        .collect()
}

/// 解析出来的无压缩 BMP 视图（只读，不复制像素）。
struct BmpView<'a> {
    width: usize,
    height: usize,
    top_down: bool,
    bpp: usize,
    offset: usize,
    stride: usize,
    bytes: &'a [u8],
}

fn parse_bmp(bytes: &[u8]) -> Option<BmpView<'_>> {
    if bytes.len() < 54 || &bytes[0..2] != b"BM" {
        return None;
    }
    let offset = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]) as usize;
    let dib_size = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]) as usize;
    if dib_size < 40 {
        return None;
    }
    let width = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let raw_height = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
    let bpp = u16::from_le_bytes([bytes[28], bytes[29]]) as usize;
    let compression = u32::from_le_bytes([bytes[30], bytes[31], bytes[32], bytes[33]]);
    if compression != 0 || width <= 0 || raw_height == 0 || (bpp != 24 && bpp != 32) {
        return None;
    }
    let width = width as usize;
    let height = raw_height.unsigned_abs() as usize;
    let stride = ((width * bpp).div_ceil(32)) * 4;
    let end = offset.checked_add(stride.checked_mul(height)?)?;
    if end > bytes.len() {
        return None;
    }
    Some(BmpView {
        width,
        height,
        top_down: raw_height < 0,
        bpp,
        offset,
        stride,
        bytes,
    })
}

fn bmp_pixel(view: &BmpView<'_>, x: usize, y: usize) -> [u8; 3] {
    let row = if view.top_down { y } else { view.height - 1 - y };
    let at = view.offset + row * view.stride + x * (view.bpp / 8);
    [view.bytes[at], view.bytes[at + 1], view.bytes[at + 2]]
}

/// 把像素数组编码成 top-down 32-bit 无压缩 BMP（与 `screenshot_native` 同口径）。
fn encode_bmp_32(width: usize, height: usize, pixels: &[u8]) -> Vec<u8> {
    let pixel_bytes = width * height * 4;
    let file_len = 54 + pixel_bytes;
    let mut out = Vec::with_capacity(file_len);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_len as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(-(height as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(pixels);
    out
}

/// 送 OCR 前的预处理：大窗口截图裁掉顶部约 8%（标题栏 / 菜单栏），再把长边
/// 等比缩放到 [`OCR_MAX_LONG_SIDE`] 以内；解析不了就原样返回。
pub(super) fn prepare_ocr_bmp(bytes: &[u8]) -> Vec<u8> {
    let Some(view) = parse_bmp(bytes) else {
        return bytes.to_vec();
    };
    let crop_top = if view.height >= OCR_TOP_CROP_MIN_HEIGHT {
        view.height * OCR_TOP_CROP_PERCENT / 100
    } else {
        0
    };
    let crop_height = view.height.saturating_sub(crop_top);
    if crop_height == 0 {
        return bytes.to_vec();
    }
    let long_side = view.width.max(crop_height);
    let (dst_width, dst_height) = if long_side > OCR_MAX_LONG_SIDE {
        let scale = OCR_MAX_LONG_SIDE as f64 / long_side as f64;
        (
            ((view.width as f64 * scale).round() as usize).max(1),
            ((crop_height as f64 * scale).round() as usize).max(1),
        )
    } else {
        (view.width, crop_height)
    };
    let mut pixels = vec![0u8; dst_width * dst_height * 4];
    for dy in 0..dst_height {
        let sy0 = crop_top + dy * crop_height / dst_height;
        let sy1 = (crop_top + (dy + 1) * crop_height / dst_height)
            .max(sy0 + 1)
            .min(view.height);
        for dx in 0..dst_width {
            let sx0 = dx * view.width / dst_width;
            let sx1 = ((dx + 1) * view.width / dst_width).max(sx0 + 1).min(view.width);
            let (mut blue, mut green, mut red, mut count) = (0u32, 0u32, 0u32, 0u32);
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let pixel = bmp_pixel(&view, sx, sy);
                    blue += pixel[0] as u32;
                    green += pixel[1] as u32;
                    red += pixel[2] as u32;
                    count += 1;
                }
            }
            let count = count.max(1);
            let at = (dy * dst_width + dx) * 4;
            pixels[at] = (blue / count) as u8;
            pixels[at + 1] = (green / count) as u8;
            pixels[at + 2] = (red / count) as u8;
            pixels[at + 3] = 255;
        }
    }
    encode_bmp_32(dst_width, dst_height, &pixels)
}

// ── Track B：轻量多模态 JPEG 截图（`<root>/cache/pet-vision/latest.jpg`）──

/// 滚动覆写的唯一截图路径（绝不堆积垃圾文件）。
pub(super) fn vision_latest_path(root: &Path) -> PathBuf {
    root.join("cache").join("pet-vision").join("latest.jpg")
}

/// 把抓到的 BMP 等比缩到长边 `<= VISION_MAX_LONG_SIDE`（看屏要看整屏，不裁顶部），
/// 输出 top-down 24bpp BGR（行按 4 字节对齐），供 JPEG 编码器直接吃。
fn prepare_vision_pixels(view: &BmpView<'_>) -> (usize, usize, Vec<u8>) {
    let long_side = view.width.max(view.height);
    let (dst_width, dst_height) = if long_side > VISION_MAX_LONG_SIDE {
        let scale = VISION_MAX_LONG_SIDE as f64 / long_side as f64;
        (
            ((view.width as f64 * scale).round() as usize).max(1),
            ((view.height as f64 * scale).round() as usize).max(1),
        )
    } else {
        (view.width, view.height)
    };
    let stride = (dst_width * 3).div_ceil(4) * 4;
    let mut pixels = vec![0u8; stride * dst_height];
    for dy in 0..dst_height {
        let sy0 = dy * view.height / dst_height;
        let sy1 = ((dy + 1) * view.height / dst_height)
            .max(sy0 + 1)
            .min(view.height);
        for dx in 0..dst_width {
            let sx0 = dx * view.width / dst_width;
            let sx1 = ((dx + 1) * view.width / dst_width)
                .max(sx0 + 1)
                .min(view.width);
            let (mut blue, mut green, mut red, mut count) = (0u32, 0u32, 0u32, 0u32);
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let pixel = bmp_pixel(view, sx, sy);
                    blue += pixel[0] as u32;
                    green += pixel[1] as u32;
                    red += pixel[2] as u32;
                    count += 1;
                }
            }
            let count = count.max(1);
            let at = dy * stride + dx * 3;
            pixels[at] = (blue / count) as u8;
            pixels[at + 1] = (green / count) as u8;
            pixels[at + 2] = (red / count) as u8;
        }
    }
    (dst_width, dst_height, pixels)
}

/// 基线 JPEG 编码（质量 [`VISION_JPEG_QUALITY`]）。
///
/// `lunac-daemon` 没有直接依赖 `image` crate（独占文件之外不能动 `Cargo.toml`），
/// 这里走系统自带的 GDI+ 编码器（JPEG 编码器 CLSID 固定 + 质量参数走
/// `EncoderParameters`），只在 Windows 下可用；其它平台直接返回 `Err`，
/// 调用方按「没有截图」降级。
#[cfg(windows)]
mod vision_jpeg {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::OnceLock;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct StartupInput {
        version: u32,
        debug_event_callback: Option<unsafe extern "system" fn(i32, *const u8) -> i32>,
        suppress_background_thread: i32,
        suppress_external_codecs: i32,
    }

    #[repr(C)]
    struct EncoderParameter {
        clsid: Guid,
        number_of_values: u32,
        value_type: u32,
        value: *mut c_void,
    }

    #[repr(C)]
    struct EncoderParameters {
        count: u32,
        parameter: [EncoderParameter; 1],
    }

    #[allow(non_snake_case)]
    #[link(name = "gdiplus")]
    extern "system" {
        fn GdiplusStartup(
            token: *mut usize,
            input: *const StartupInput,
            output: *mut c_void,
        ) -> i32;
        fn GdipCreateBitmapFromScan0(
            width: i32,
            height: i32,
            stride: i32,
            format: i32,
            scan0: *const u8,
            bitmap: *mut *mut c_void,
        ) -> i32;
        fn GdipSaveImageToFile(
            image: *mut c_void,
            filename: *const u16,
            clsid_encoder: *const Guid,
            encoder_params: *const EncoderParameters,
        ) -> i32;
        fn GdipDisposeImage(image: *mut c_void) -> i32;
    }

    /// `PixelFormat24bppRGB`（内存布局为 BGR）。
    const PIXEL_FORMAT_24BPP_RGB: i32 = 0x0002_1808;
    /// `EncoderParameterValueTypeLong`（GDI+ 枚举值为 4，1 是 Byte）。
    const PARAM_TYPE_LONG: u32 = 4;
    const JPEG_ENCODER: Guid = Guid {
        data1: 0x557C_F401,
        data2: 0x1A04,
        data3: 0x11D3,
        data4: [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E],
    };
    const QUALITY_PARAM: Guid = Guid {
        data1: 0x1D5B_E4B5,
        data2: 0xFA4A,
        data3: 0x452D,
        data4: [0x9C, 0xDD, 0x5D, 0xB3, 0x51, 0x05, 0xE7, 0xEB],
    };

    static STARTED: OnceLock<bool> = OnceLock::new();

    fn ensure_started() -> bool {
        *STARTED.get_or_init(|| unsafe {
            let input = StartupInput {
                version: 1,
                debug_event_callback: None,
                suppress_background_thread: 0,
                suppress_external_codecs: 0,
            };
            let mut token: usize = 0;
            GdiplusStartup(&mut token, &input, std::ptr::null_mut()) == 0 && token != 0
        })
    }

    pub(super) fn save_jpeg_bgr(
        width: usize,
        height: usize,
        stride: usize,
        pixels: &[u8],
        quality: i32,
        path: &Path,
    ) -> Result<(), ()> {
        if width == 0 || height == 0 || pixels.len() < stride * height || !ensure_started() {
            return Err(());
        }
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut quality_value = quality.clamp(1, 100) as u32;
        let params = EncoderParameters {
            count: 1,
            parameter: [EncoderParameter {
                clsid: QUALITY_PARAM,
                number_of_values: 1,
                value_type: PARAM_TYPE_LONG,
                value: &mut quality_value as *mut u32 as *mut c_void,
            }],
        };
        unsafe {
            let mut bitmap: *mut c_void = std::ptr::null_mut();
            if GdipCreateBitmapFromScan0(
                width as i32,
                height as i32,
                stride as i32,
                PIXEL_FORMAT_24BPP_RGB,
                pixels.as_ptr(),
                &mut bitmap,
            ) != 0
                || bitmap.is_null()
            {
                return Err(());
            }
            let status = GdipSaveImageToFile(bitmap, wide.as_ptr(), &JPEG_ENCODER, &params);
            GdipDisposeImage(bitmap);
            if status != 0 {
                return Err(());
            }
        }
        Ok(())
    }
}

fn encode_vision_jpeg(
    width: usize,
    height: usize,
    stride: usize,
    pixels: &[u8],
    path: &Path,
) -> Result<(), ()> {
    #[cfg(windows)]
    {
        vision_jpeg::save_jpeg_bgr(width, height, stride, pixels, VISION_JPEG_QUALITY, path)
    }
    #[cfg(not(windows))]
    {
        let _ = (width, height, stride, pixels, path);
        Err(())
    }
}

/// 把抓到的 BMP 画面编码成轻量 JPEG 并**原子覆写**到
/// `cache/pet-vision/latest.jpg`（先写临时文件再 rename，滚动复用同一文件）。
/// 编码 / 落盘任何一步失败都返回空串，绝不影响 `ocrExcerpt`。
pub(super) fn write_vision_jpeg(root: &Path, bmp: &[u8]) -> String {
    let Some(view) = parse_bmp(bmp) else {
        return String::new();
    };
    let (width, height, pixels) = prepare_vision_pixels(&view);
    let stride = (width * 3).div_ceil(4) * 4;
    let target = vision_latest_path(root);
    let Some(dir) = target.parent() else {
        return String::new();
    };
    if std::fs::create_dir_all(dir).is_err() {
        return String::new();
    }
    let tmp = dir.join(format!("latest-{}.jpg.tmp", unix_millis()));
    if encode_vision_jpeg(width, height, stride, &pixels, &tmp).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return String::new();
    }
    if std::fs::rename(&tmp, &target).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return String::new();
    }
    target.to_string_lossy().to_string()
}

// ── Wave 2A：64-bit 视觉哈希（dHash）防抖 ─────────────────────────

/// 9×8 灰度网格的取样边长：9 列相邻差分 → 每行 8 bit × 8 行 = 64 bit。
pub(crate) const DHASH_GRID_WIDTH: usize = 9;
/// 9×8 灰度网格的行数。
pub(crate) const DHASH_GRID_HEIGHT: usize = 8;
/// 汉明距离 `<=` 该阈值视为「同一幅画面」（编码噪声 / 光标闪动容忍）。
pub(crate) const DHASH_UNCHANGED_MAX_DISTANCE: u32 = 4;
/// 首帧没有「上一帧」可比较，汉明距离固定报 64（`u64` 位数上限）。
pub(crate) const DHASH_FIRST_FRAME_DISTANCE: u32 = 64;

/// 8×8 差分哈希：逐行比较相邻灰度（`luma[y*9 + x] > luma[y*9 + x + 1]` 置位），
/// 按 `y*8 + x` 升序填进 64 位指纹。纯函数，越界索引一律按 0 处理，绝不 panic。
pub(crate) fn compute_dhash_from_luma(luma_9x8: &[u8]) -> u64 {
    let mut hash = 0u64;
    for y in 0..DHASH_GRID_HEIGHT {
        for x in 0..DHASH_GRID_HEIGHT {
            let at = y * DHASH_GRID_WIDTH + x;
            let left = luma_9x8.get(at).copied().unwrap_or(0);
            let right = luma_9x8.get(at + 1).copied().unwrap_or(0);
            if left > right {
                hash |= 1u64 << (y * DHASH_GRID_HEIGHT + x);
            }
        }
    }
    hash
}

/// 两个 64-bit 指纹的汉明距离（不同 bit 的个数，0..=64）。
pub(crate) fn hamming_distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// 把整帧 BMP 采样成 9×8 灰度网格：每格取该区域像素的平均 BT.601 亮度。
/// 区域边界做 `.min(..)` 夹紧，退化尺寸（1 像素宽等）也不会越界。
fn sample_luma_9x8(view: &BmpView<'_>) -> [u8; DHASH_GRID_WIDTH * DHASH_GRID_HEIGHT] {
    let mut luma = [0u8; DHASH_GRID_WIDTH * DHASH_GRID_HEIGHT];
    if view.width == 0 || view.height == 0 {
        return luma;
    }
    for gy in 0..DHASH_GRID_HEIGHT {
        let sy0 = gy * view.height / DHASH_GRID_HEIGHT;
        let sy1 = ((gy + 1) * view.height / DHASH_GRID_HEIGHT)
            .max(sy0 + 1)
            .min(view.height);
        for gx in 0..DHASH_GRID_WIDTH {
            let sx0 = gx * view.width / DHASH_GRID_WIDTH;
            let sx1 = ((gx + 1) * view.width / DHASH_GRID_WIDTH)
                .max(sx0 + 1)
                .min(view.width);
            let (mut sum, mut count) = (0u32, 0u32);
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let pixel = bmp_pixel(view, sx, sy);
                    sum += (pixel[2] as u32 * 299 + pixel[1] as u32 * 587 + pixel[0] as u32 * 114)
                        / 1000;
                    count += 1;
                }
            }
            luma[gy * DHASH_GRID_WIDTH + gx] = if count == 0 { 0 } else { (sum / count) as u8 };
        }
    }
    luma
}

/// 整帧 BMP 的 64-bit dHash 指纹（解析不了就回 0）。
fn screen_frame_hash(bmp: &[u8]) -> u64 {
    let Some(view) = parse_bmp(bmp) else {
        return 0;
    };
    compute_dhash_from_luma(&sample_luma_9x8(&view))
}

/// 上一次看屏帧的状态（进程内，线程安全）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LastScreenFrame {
    /// 上一帧的 64-bit dHash。
    pub(crate) hash: u64,
    /// 上一帧的前台窗口标题（标题变了也算画面变了）。
    pub(crate) window_title: String,
    /// 连续静止次数（画面变化时清零）。
    pub(crate) static_streak: u32,
}

/// 一帧的防抖判定结果（直接映射到 `/api/pet/context/capture` 的响应字段）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScreenDebounce {
    /// 本帧指纹的 16 进制字符串（16 位小写）。
    pub(crate) screen_hash: String,
    /// 与上一帧的汉明距离（首帧为 64）。
    pub(crate) hamming_distance: u32,
    /// 汉明距离 `<= 4` 且前台窗口标题未变 → `true`。
    pub(crate) screen_unchanged: bool,
    /// 连续静止次数（本帧变化则为 0）。
    pub(crate) static_streak: u32,
}

/// 纯函数防抖判定：给定上一帧状态与本帧（指纹 + 窗口标题）算判定结果。
fn evaluate_screen_frame(
    previous: Option<&LastScreenFrame>,
    hash: u64,
    window_title: &str,
) -> ScreenDebounce {
    let Some(previous) = previous else {
        return ScreenDebounce {
            screen_hash: format!("{hash:016x}"),
            hamming_distance: DHASH_FIRST_FRAME_DISTANCE,
            screen_unchanged: false,
            static_streak: 0,
        };
    };
    let distance = hamming_distance(previous.hash, hash);
    let unchanged =
        distance <= DHASH_UNCHANGED_MAX_DISTANCE && previous.window_title == window_title;
    ScreenDebounce {
        screen_hash: format!("{hash:016x}"),
        hamming_distance: distance,
        screen_unchanged: unchanged,
        static_streak: if unchanged {
            previous.static_streak.saturating_add(1)
        } else {
            0
        },
    }
}

/// 进程内「上一帧」槽：锁中毒也照常恢复（`into_inner`），绝不 panic。
static LAST_SCREEN_FRAME: std::sync::OnceLock<std::sync::Mutex<Option<LastScreenFrame>>> =
    std::sync::OnceLock::new();

fn last_screen_frame() -> &'static std::sync::Mutex<Option<LastScreenFrame>> {
    LAST_SCREEN_FRAME.get_or_init(|| std::sync::Mutex::new(None))
}

/// 用本帧更新防抖状态（原子：判定 + 写回在同一把锁里），返回本帧判定结果。
fn update_screen_debounce(hash: u64, window_title: &str) -> ScreenDebounce {
    let slot = last_screen_frame();
    let mut guard = match slot.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let verdict = evaluate_screen_frame(guard.as_ref(), hash, window_title);
    *guard = Some(LastScreenFrame {
        hash,
        window_title: window_title.to_string(),
        static_streak: verdict.static_streak,
    });
    verdict
}

/// 前台窗口标题：复用 `screenshot_native` 的原生窗口枚举（真实 Z-order 首位即前台）。
/// 拿不到（非 Windows / 解析失败）一律回空串，绝不影响看屏主链路。
fn foreground_window_title(root: &Path) -> String {
    let response = super::super::screenshot_native::dispatch(
        root,
        "GET",
        "windows",
        "/api/pet/context/capture",
        &[],
    );
    let Ok(parsed) = serde_json::from_str::<Value>(&response.body) else {
        return String::new();
    };
    parsed
        .get("windows")
        .and_then(Value::as_array)
        .and_then(|windows| windows.first())
        .and_then(|window| window.get("title"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// 崩溃隔离护栏：把可能 panic 的底层调用（抓屏 / JPEG 编码 / OCR）关进
/// `catch_unwind`，异常只回 `Err(结构化消息)`，绝不向上传播拖垮 `lunac-daemon`。
fn panic_guard<T>(what: &str, run: impl FnOnce() -> T) -> Result<T, String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(value) => Ok(value),
        Err(payload) => {
            let detail = payload
                .downcast_ref::<&str>()
                .map(|text| (*text).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".to_string());
            let message = format!("{what} panicked: {detail}");
            lunac_core::log::error(format!("[pet-context] {message}"));
            Err(message)
        }
    }
}

/// 看屏链路的失败兜底：结构化错误 JSON（绝不 panic，也绝不空响应体）。
fn context_capture_error(message: &str) -> Response {
    Response::ok(json!({
        "ok": false,
        "error": message,
        "ocrExcerpt": "",
        "charCount": 0,
        "imagePath": "",
        "screenHash": "",
        "hammingDistance": DHASH_FIRST_FRAME_DISTANCE,
        "screenUnchanged": false,
        "staticStreak": 0,
    }))
}

/// `POST /api/pet/context/capture` — 真看屏 ROI WinRT OCR 采集。
///
/// 请求体可带 `{ "rect": { "x", "y", "w", "h" } }`（物理像素，缺省取光标所在显示器）。
/// 抓屏复用 `screenshot_native` 的 `GET /api/tools/screenshot/capture`（原生 BitBlt），
/// BMP 落临时文件后交给 `lunac_core::ocr::recognize_image`（本地 WinRT，0 Token），
/// 临时文件用完立刻删除。任何失败都静默回空摘录，绝不打断主动链路。
pub(super) fn context_capture(root: &Path, body: &[u8]) -> Response {
    match panic_guard("context_capture", || context_capture_inner(root, body)) {
        Ok(response) => response,
        Err(message) => context_capture_error(&message),
    }
}

fn context_capture_inner(root: &Path, body: &[u8]) -> Response {
    let empty = || {
        Response::ok(json!({
            "ok": true,
            "ocrExcerpt": "",
            "charCount": 0,
            "imagePath": "",
            "screenHash": "",
            "hammingDistance": DHASH_FIRST_FRAME_DISTANCE,
            "screenUnchanged": false,
            "staticStreak": 0,
        }))
    };
    let started = std::time::Instant::now();
    let payload = body_json(body).unwrap_or_else(|_| json!({}));
    let rect = parse_capture_rect_value(payload.get("rect"));
    let target = match rect {
        Some((x, y, w, h)) => {
            format!("/api/pet/context/capture?x={x}&y={y}&w={w}&h={h}")
        }
        None => "/api/pet/context/capture".to_string(),
    };
    let captured = match panic_guard("screenshot capture", || {
        super::super::screenshot_native::dispatch(root, "GET", "capture", &target, &[])
    }) {
        Ok(response) => response,
        Err(message) => return context_capture_error(&message),
    };
    let Some(bmp) = captured.binary.filter(|bytes| !bytes.is_empty()) else {
        return empty();
    };
    // Wave 2A：64-bit 视觉哈希防抖 —— 静止画面重复抓屏时把判定结果一并带回去。
    let frame_hash = match panic_guard("dhash", || screen_frame_hash(&bmp)) {
        Ok(hash) => hash,
        Err(message) => return context_capture_error(&message),
    };
    let window_title =
        panic_guard("foreground title", || foreground_window_title(root)).unwrap_or_default();
    let debounce = update_screen_debounce(frame_hash, &window_title);
    // Track B：同一帧顺手产出轻量多模态 JPEG（失败回空串，OCR 照常跑）。
    let image_path = match panic_guard("vision jpeg", || write_vision_jpeg(root, &bmp)) {
        Ok(path) => path,
        Err(_) => String::new(),
    };
    let prepared = match panic_guard("ocr bmp", || prepare_ocr_bmp(&bmp)) {
        Ok(prepared) => prepared,
        Err(message) => return context_capture_error(&message),
    };
    let tmp = std::env::temp_dir().join(format!(
        "lunac-pet-roi-{}-{}.bmp",
        std::process::id(),
        unix_millis()
    ));
    if std::fs::write(&tmp, &prepared).is_err() {
        return empty();
    }
    let recognized = match panic_guard("ocr", || {
        lunac_core::ocr::recognize_image(root, &tmp.display().to_string(), "chs")
    }) {
        Ok(result) => result,
        Err(message) => {
            let _ = std::fs::remove_file(&tmp);
            return context_capture_error(&message);
        }
    };
    let _ = std::fs::remove_file(&tmp);
    let excerpt = match recognized {
        Ok(lines) => clean_ocr_excerpt(&lines),
        Err(_) => String::new(),
    };
    let char_count = excerpt.chars().count();
    let rect_label = match rect {
        Some((x, y, w, h)) => format!("{w}x{h}+{x}+{y}"),
        None => "auto".to_string(),
    };
    lunac_core::log::info(format!(
        "[pet-context] rect={rect_label} elapsed_ms={} charCount={char_count} hamming={} staticStreak={}",
        started.elapsed().as_millis(),
        debounce.hamming_distance,
        debounce.static_streak
    ));
    Response::ok(json!({
        "ok": true,
        "ocrExcerpt": excerpt,
        "charCount": char_count,
        "imagePath": image_path,
        "screenHash": debounce.screen_hash,
        "hammingDistance": debounce.hamming_distance,
        "screenUnchanged": debounce.screen_unchanged,
        "staticStreak": debounce.static_streak,
    }))
}

// ── 桌宠人格提示词自举建议池（Slice S1a）──────────────────────────

/// 待审建议池路径：`<root>/state/pet-persona-suggestions.json`（无 BOM UTF-8）。
pub(super) fn persona_suggestions_path(root: &Path) -> PathBuf {
    root.join("state").join("pet-persona-suggestions.json")
}

pub(super) fn load_persona_suggestions(root: &Path) -> Vec<Value> {
    std::fs::read_to_string(persona_suggestions_path(root))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|value| {
            value
                .get("suggestions")
                .and_then(Value::as_array)
                .cloned()
        })
        .unwrap_or_default()
}

pub(super) fn save_persona_suggestions(root: &Path, items: &[Value]) -> Result<(), String> {
    let path = persona_suggestions_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("创建目录失败：{error}"))?;
    }
    let text = serde_json::to_string_pretty(&json!({ "suggestions": items }))
        .map_err(|error| format!("序列化失败：{error}"))?;
    std::fs::write(&path, text).map_err(|error| format!("写入失败：{error}"))
}

/// `GET /api/pet/persona/suggestions[?personaId=<id>]` — 待审建议列表。
pub(super) fn persona_suggestions_get(root: &Path, target: &str) -> Response {
    let filter = query_param(target, "personaId").unwrap_or_default();
    let filter = filter.trim();
    let suggestions: Vec<Value> = load_persona_suggestions(root)
        .into_iter()
        .filter(|item| {
            filter.is_empty()
                || item.get("personaId").and_then(Value::as_str) == Some(filter)
        })
        .collect();
    Response::ok(json!({ "ok": true, "suggestions": suggestions }))
}

/// `POST /api/pet/persona/suggestions/add` — 去重追加一条待审建议（绝不改 personas.json）。
pub(super) fn persona_suggestions_add(root: &Path, body: &[u8]) -> Response {
    let payload = match request_object(body) {
        Ok(map) => Value::Object(map),
        Err(response) => return response,
    };
    let persona_id = payload
        .get("personaId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let suggestion = payload
        .get("suggestion")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if persona_id.is_empty() || suggestion.is_empty() {
        return Response::error("400 Bad Request", "personaId and suggestion are required");
    }
    let reason = payload
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let mut items = load_persona_suggestions(root);
    if items.iter().any(|item| {
        item.get("personaId").and_then(Value::as_str) == Some(persona_id.as_str())
            && item.get("suggestion").and_then(Value::as_str) == Some(suggestion.as_str())
    }) {
        return Response::ok(json!({
            "ok": true,
            "duplicate": true,
            "suggestions": items,
        }));
    }
    static SUGGESTION_SEQ: AtomicU64 = AtomicU64::new(0);
    let stamp = unix_millis();
    let seq = SUGGESTION_SEQ.fetch_add(1, Ordering::SeqCst);
    items.push(json!({
        "id": format!("pgs-{stamp}-{seq}"),
        "personaId": persona_id,
        "suggestion": suggestion,
        "reason": reason,
        "createdAtMs": stamp,
    }));
    match save_persona_suggestions(root, &items) {
        Ok(()) => Response::ok(json!({
            "ok": true,
            "duplicate": false,
            "suggestions": items,
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

/// `POST /api/pet/persona/suggestions/adopt` — 把建议文本（或用户编辑后的文本）安全
/// 追加到 `config/pet/personas.json` 对应人格 `prompt` 的 `【偏好演进区】` 段落之下
/// （没有该段就在末尾自动补全段落头；只改 `prompt`，不动任何其他字段），并从待审池
/// 删除该条。
pub(super) fn persona_suggestions_adopt(root: &Path, body: &[u8]) -> Response {
    let payload = match request_object(body) {
        Ok(map) => Value::Object(map),
        Err(response) => return response,
    };
    let id = payload
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if id.is_empty() {
        return Response::error("400 Bad Request", "id is required");
    }
    let mut items = load_persona_suggestions(root);
    let Some(position) = items
        .iter()
        .position(|item| item.get("id").and_then(Value::as_str) == Some(id.as_str()))
    else {
        return Response::ok(json!({ "ok": false, "error": "建议不存在或已被处理" }));
    };
    let entry = items[position].clone();
    // Wave 2：可选 `targetPersonaId`（兼容 `target_persona_id`）—— 传了就把润色后
    // 的建议追加到指定目标人格；未传保持原逻辑（追加到条目绑定的当前激活人格）。
    let target_persona_id = payload
        .get("targetPersonaId")
        .or_else(|| payload.get("target_persona_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string);
    let persona_id = target_persona_id.unwrap_or_else(|| {
        entry
            .get("personaId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    });
    let suggestion = payload
        .get("editedText")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            entry
                .get("suggestion")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        });
    if persona_id.is_empty() || suggestion.is_empty() {
        return Response::ok(json!({ "ok": false, "error": "建议内容为空，无法并入人格提示词" }));
    }

    let path = root.join("config").join("pet").join("personas.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Response::ok(json!({ "ok": false, "error": "找不到人格配置 personas.json" }));
    };
    let Ok(mut store) = serde_json::from_str::<Value>(&raw) else {
        return Response::ok(json!({ "ok": false, "error": "人格配置损坏，无法写入" }));
    };
    let Some(persona) = store
        .get_mut("personas")
        .and_then(Value::as_array_mut)
        .and_then(|personas| {
            personas
                .iter_mut()
                .find(|item| item.get("id").and_then(Value::as_str) == Some(persona_id.as_str()))
        })
    else {
        return Response::ok(json!({ "ok": false, "error": "找不到对应人格" }));
    };
    let Some(object) = persona.as_object_mut() else {
        return Response::ok(json!({ "ok": false, "error": "人格条目格式异常" }));
    };
    let previous = object
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_end()
        .to_string();
    let merged_prompt = merge_persona_suggestion(&previous, &suggestion);
    object.insert("prompt".to_string(), Value::String(merged_prompt.clone()));
    let Ok(text) = serde_json::to_string_pretty(&store) else {
        return Response::ok(json!({ "ok": false, "error": "序列化人格配置失败" }));
    };
    if let Err(error) = std::fs::write(&path, text) {
        return Response::ok(json!({ "ok": false, "error": format!("写入人格配置失败：{error}") }));
    }
    items.remove(position);
    if let Err(error) = save_persona_suggestions(root, &items) {
        return Response::ok(json!({ "ok": false, "error": error }));
    }
    Response::ok(json!({
        "ok": true,
        "personaId": persona_id,
        "prompt": merged_prompt,
        "suggestions": items,
    }))
}

/// 偏好演进区段头：自举建议统一有序追加到这一段之下，长期演进不会把提示词堆乱。
const PREFERENCE_SECTION: &str = "【偏好演进区】";

/// 把一条自举建议并入人格提示词：
///   · 已有 `【偏好演进区】` 段 ⇒ 追加到该段末尾（若后面还有其它段则插在下一段之前）；
///   · 没有该段 ⇒ 末尾补全 `\n\n【偏好演进区】\n` 再追加条目；
///   · 原提示词为空 ⇒ 直接以该段开头。
fn merge_persona_suggestion(previous: &str, suggestion: &str) -> String {
    let previous = previous.trim_end();
    if previous.is_empty() {
        return format!("{PREFERENCE_SECTION}\n{suggestion}");
    }
    let Some(at) = previous.find(PREFERENCE_SECTION) else {
        return format!("{previous}\n\n{PREFERENCE_SECTION}\n{suggestion}");
    };
    let section_start = at + PREFERENCE_SECTION.len();
    let rest = &previous[section_start..];
    match rest.find("\n【") {
        Some(next) => {
            let insert_at = section_start + next;
            let head = previous[..insert_at].trim_end();
            let tail = &previous[insert_at..];
            format!("{head}\n{suggestion}{tail}")
        }
        None => format!("{previous}\n{suggestion}"),
    }
}

/// `POST /api/pet/persona/suggestions/delete` — 从待审池物理删除该条。
pub(super) fn persona_suggestions_delete(root: &Path, body: &[u8]) -> Response {
    let payload = match request_object(body) {
        Ok(map) => Value::Object(map),
        Err(response) => return response,
    };
    let id = payload
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if id.is_empty() {
        return Response::error("400 Bad Request", "id is required");
    }
    let mut items = load_persona_suggestions(root);
    let before = items.len();
    items.retain(|item| item.get("id").and_then(Value::as_str) != Some(id.as_str()));
    let removed = before.saturating_sub(items.len());
    match save_persona_suggestions(root, &items) {
        Ok(()) => Response::ok(json!({
            "ok": true,
            "removed": removed,
            "suggestions": items,
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_root(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "lunac-pet-adopt-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn persona_suggestions_adopt_writes_target_persona_id() {
        let root = temp_root("target");
        let personas_path = root.join("config").join("pet").join("personas.json");
        std::fs::create_dir_all(personas_path.parent().unwrap()).unwrap();
        std::fs::write(
            &personas_path,
            serde_json::to_string_pretty(&json!({
                "personas": [
                    { "id": "gentle", "name": "温柔", "prompt": "温柔提示词", "builtin": true },
                    { "id": "sharp", "name": "毒舌", "prompt": "毒舌提示词", "builtin": true }
                ]
            }))
            .unwrap(),
        )
        .unwrap();

        let added = persona_suggestions_add(
            &root,
            json!({
                "personaId": "gentle",
                "suggestion": "少说教，多倾听",
                "reason": "用户吐槽",
            })
            .to_string()
            .as_bytes(),
        );
        let value: Value = serde_json::from_str(&added.body).unwrap();
        let id = value["suggestions"][0]["id"].as_str().unwrap().to_string();

        // 传 targetPersonaId：追加到 sharp 而不是条目绑定的 gentle。
        let adopted = persona_suggestions_adopt(
            &root,
            json!({
                "id": id,
                "editedText": "回复时少一点说教",
                "targetPersonaId": "sharp",
            })
            .to_string()
            .as_bytes(),
        );
        let value: Value = serde_json::from_str(&adopted.body).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["personaId"], "sharp");
        assert_eq!(
            value["prompt"],
            "毒舌提示词\n\n【偏好演进区】\n回复时少一点说教"
        );

        let store: Value =
            serde_json::from_str(&std::fs::read_to_string(&personas_path).unwrap()).unwrap();
        let personas = store["personas"].as_array().unwrap();
        let gentle = personas.iter().find(|p| p["id"] == "gentle").unwrap();
        let sharp = personas.iter().find(|p| p["id"] == "sharp").unwrap();
        assert_eq!(gentle["prompt"], "温柔提示词");
        assert_eq!(
            sharp["prompt"],
            "毒舌提示词\n\n【偏好演进区】\n回复时少一点说教"
        );
        // 待审池里该条被移除。
        assert!(load_persona_suggestions(&root).is_empty());
    }

    #[test]
    fn persona_suggestions_adopt_accepts_snake_case_target_persona_id() {
        let root = temp_root("snake");
        let personas_path = root.join("config").join("pet").join("personas.json");
        std::fs::create_dir_all(personas_path.parent().unwrap()).unwrap();
        std::fs::write(
            &personas_path,
            serde_json::to_string_pretty(&json!({
                "personas": [
                    { "id": "gentle", "prompt": "原提示词" },
                    { "id": "sharp", "prompt": "" }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let added = persona_suggestions_add(
            &root,
            json!({ "personaId": "gentle", "suggestion": "多给具体建议" })
                .to_string()
                .as_bytes(),
        );
        let value: Value = serde_json::from_str(&added.body).unwrap();
        let id = value["suggestions"][0]["id"].as_str().unwrap().to_string();
        let adopted = persona_suggestions_adopt(
            &root,
            json!({ "id": id, "target_persona_id": "sharp" })
                .to_string()
                .as_bytes(),
        );
        let value: Value = serde_json::from_str(&adopted.body).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["personaId"], "sharp");
        assert_eq!(value["prompt"], "【偏好演进区】\n多给具体建议");
    }

    #[test]
    fn merge_persona_suggestion_appends_under_preference_section() {
        let base = "【角色定位与关系】\n温柔\n【偏好演进区】\n";
        assert_eq!(
            merge_persona_suggestion(base, "第一条偏好"),
            "【角色定位与关系】\n温柔\n【偏好演进区】\n第一条偏好"
        );
        // 段落后面还有别的段时，新条目仍插在偏好演进区末尾、下一段之前。
        let middle = "【角色定位与关系】\n温柔\n【偏好演进区】\n第一条\n【表达纪律】\n纯中文";
        assert_eq!(
            merge_persona_suggestion(middle, "第二条"),
            "【角色定位与关系】\n温柔\n【偏好演进区】\n第一条\n第二条\n【表达纪律】\n纯中文"
        );
        // 没有该段：自动补全段头。
        assert_eq!(
            merge_persona_suggestion("旧提示词", "新偏好"),
            "旧提示词\n\n【偏好演进区】\n新偏好"
        );
    }

    #[test]
    fn prepare_ocr_bmp_crops_top_and_scales_long_side() {
        let wide = encode_bmp_32(3200, 250, &vec![255u8; 3200 * 250 * 4]);
        let prepared = prepare_ocr_bmp(&wide);
        let view = parse_bmp(&prepared).expect("prepared bmp should parse");
        assert_eq!(view.width, 1600);
        // 裁掉顶部 8%（20px）再等比缩放：230 * 1600 / 3200 = 115。
        assert_eq!(view.height, 115);
        assert!(view.top_down);

        // 高度不足 240 的小窗口不裁顶部；长边未超限也不缩放。
        let small = encode_bmp_32(200, 100, &vec![200u8; 200 * 100 * 4]);
        let prepared_small = prepare_ocr_bmp(&small);
        let view = parse_bmp(&prepared_small).unwrap();
        assert_eq!((view.width, view.height), (200, 100));

        // 非 BMP 字节原样返回。
        assert_eq!(prepare_ocr_bmp(b"not a bmp"), b"not a bmp".to_vec());
    }

    #[cfg(windows)]
    #[test]
    fn vision_jpeg_scrolls_one_file_and_caps_long_side() {
        let root = std::env::temp_dir().join(format!(
            "lunac-pet-vision-{}-{}",
            std::process::id(),
            unix_millis()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("root");

        // 1600x900 的 BMP 缩到长边 1024（1024x576），原子覆写到唯一 latest.jpg。
        let mut pixels = vec![0u8; 1600 * 900 * 4];
        for (index, chunk) in pixels.chunks_exact_mut(4).enumerate() {
            chunk[0] = (index % 256) as u8;
            chunk[1] = 120;
            chunk[2] = 200;
            chunk[3] = 255;
        }
        let bmp = encode_bmp_32(1600, 900, &pixels);
        let view = parse_bmp(&bmp).unwrap();
        let (width, height, _) = prepare_vision_pixels(&view);
        assert_eq!((width, height), (1024, 576));

        let first = write_vision_jpeg(&root, &bmp);
        let second = write_vision_jpeg(&root, &bmp);
        assert_eq!(first, second);
        assert!(first.ends_with("latest.jpg"));
        let bytes = std::fs::read(&first).expect("jpeg written");
        assert_eq!(&bytes[..2], &[0xff, 0xd8]);
        assert_eq!(&bytes[bytes.len() - 2..], &[0xff, 0xd9]);
        let entries = std::fs::read_dir(root.join("cache").join("pet-vision"))
            .expect("dir")
            .count();
        assert_eq!(entries, 1);

        // 解析不了 / 空字节：返回空串，绝不 panic。
        assert_eq!(write_vision_jpeg(&root, b"not a bmp"), "");
        let _ = std::fs::remove_dir_all(&root);
    }

    // ── Wave 2A：64-bit 视觉哈希（dHash）防抖 ─────────────────────

    /// 9×8 灰度网格：每行自左向右递减（左亮右暗）→ 64 位全置 1。
    fn decreasing_luma() -> Vec<u8> {
        let mut luma = vec![0u8; DHASH_GRID_WIDTH * DHASH_GRID_HEIGHT];
        for y in 0..DHASH_GRID_HEIGHT {
            for x in 0..DHASH_GRID_WIDTH {
                luma[y * DHASH_GRID_WIDTH + x] = (200 - x * 20) as u8;
            }
        }
        luma
    }

    #[test]
    fn dhash_matches_identical_frames_and_flags_them_unchanged() {
        let luma = decreasing_luma();
        let hash = compute_dhash_from_luma(&luma);
        assert_eq!(hash, u64::MAX, "左亮右暗的每一行都该置位");
        assert_eq!(hamming_distance(hash, hash), 0);

        // 首帧：没有「上一帧」可比较，汉明距离报 64，不算静止。
        let first = evaluate_screen_frame(None, hash, "VS Code");
        assert_eq!(first.screen_hash, "ffffffffffffffff");
        assert_eq!(first.hamming_distance, DHASH_FIRST_FRAME_DISTANCE);
        assert!(!first.screen_unchanged);
        assert_eq!(first.static_streak, 0);

        // 同一画面重复看屏：距离 0 → screenUnchanged == true，静止计数递增。
        let previous = LastScreenFrame {
            hash,
            window_title: "VS Code".to_string(),
            static_streak: 0,
        };
        let second = evaluate_screen_frame(Some(&previous), hash, "VS Code");
        assert_eq!(second.hamming_distance, 0);
        assert!(second.screen_unchanged);
        assert_eq!(second.static_streak, 1);
        let third = evaluate_screen_frame(
            Some(&LastScreenFrame {
                hash,
                window_title: "VS Code".to_string(),
                static_streak: second.static_streak,
            }),
            hash,
            "VS Code",
        );
        assert_eq!(third.static_streak, 2);
    }

    #[test]
    fn dhash_tolerates_small_noise_but_flags_a_real_screen_switch() {
        let base = decreasing_luma();
        let base_hash = compute_dhash_from_luma(&base);
        let previous = LastScreenFrame {
            hash: base_hash,
            window_title: "Chrome".to_string(),
            static_streak: 3,
        };

        // 轻微变化（两格亮度漂移）：汉明距离 <= 4，仍判为静止，计数继续累加。
        let mut nudged = base.clone();
        nudged[8] = 100;
        nudged[DHASH_GRID_WIDTH + 8] = 100;
        let nudged_hash = compute_dhash_from_luma(&nudged);
        let distance = hamming_distance(base_hash, nudged_hash);
        assert!(
            (1..=DHASH_UNCHANGED_MAX_DISTANCE).contains(&distance),
            "轻微变化 distance={distance}"
        );
        let slight = evaluate_screen_frame(Some(&previous), nudged_hash, "Chrome");
        assert!(slight.screen_unchanged);
        assert_eq!(slight.static_streak, 4);

        // 明显切屏（每行灰度反差全部翻转）：汉明距离 > 10，静止计数清零。
        let mut switched = vec![0u8; DHASH_GRID_WIDTH * DHASH_GRID_HEIGHT];
        for y in 0..DHASH_GRID_HEIGHT {
            for x in 0..DHASH_GRID_WIDTH {
                switched[y * DHASH_GRID_WIDTH + x] = (40 + x * 20) as u8;
            }
        }
        let switched_hash = compute_dhash_from_luma(&switched);
        let distance = hamming_distance(base_hash, switched_hash);
        assert!(distance > 10, "明显切屏 distance={distance}");
        let cut = evaluate_screen_frame(Some(&previous), switched_hash, "Chrome");
        assert!(!cut.screen_unchanged);
        assert_eq!(cut.static_streak, 0);
    }

    #[test]
    fn window_title_change_breaks_the_static_streak() {
        let hash = compute_dhash_from_luma(&decreasing_luma());
        let previous = LastScreenFrame {
            hash,
            window_title: "Chrome".to_string(),
            static_streak: 5,
        };
        let verdict = evaluate_screen_frame(Some(&previous), hash, "记事本");
        assert_eq!(verdict.hamming_distance, 0);
        assert!(!verdict.screen_unchanged, "窗口标题变了就不算静止画面");
        assert_eq!(verdict.static_streak, 0);
    }

    #[test]
    fn screen_frame_hash_is_stable_for_the_same_bmp_and_jumps_on_a_new_screen() {
        // 左亮右暗渐变帧。
        let mut pixels = vec![0u8; 90 * 80 * 4];
        for (index, chunk) in pixels.chunks_exact_mut(4).enumerate() {
            let level = (240 - (index % 90) * 2) as u8;
            chunk[0] = level;
            chunk[1] = level;
            chunk[2] = level;
            chunk[3] = 255;
        }
        let bmp = encode_bmp_32(90, 80, &pixels);
        let hash = screen_frame_hash(&bmp);
        assert_eq!(hash, u64::MAX);
        assert_eq!(hamming_distance(hash, screen_frame_hash(&bmp)), 0);

        // 反过来的渐变（左暗右亮）：整屏换掉，汉明距离应远超防抖阈值。
        for (index, chunk) in pixels.chunks_exact_mut(4).enumerate() {
            let level = (62 + (index % 90) * 2) as u8;
            chunk[0] = level;
            chunk[1] = level;
            chunk[2] = level;
            chunk[3] = 255;
        }
        let flipped = encode_bmp_32(90, 80, &pixels);
        let distance = hamming_distance(hash, screen_frame_hash(&flipped));
        assert!(distance > 10, "明显切屏 distance={distance}");

        // 解析不了 / 空字节：回 0，绝不 panic；退化尺寸（1x1）也不越界。
        assert_eq!(screen_frame_hash(b"not a bmp"), 0);
        assert_eq!(screen_frame_hash(&[]), 0);
        let tiny = encode_bmp_32(1, 1, &[10, 20, 30, 255]);
        let _ = screen_frame_hash(&tiny);
    }

    #[test]
    fn panic_guard_turns_panics_into_structured_errors() {
        // 底层 panic 被关进护栏：回 Err，而不是把调用方一起带走。
        let caught: Result<u32, String> = panic_guard("boom", || panic!("底层炸了"));
        let message = caught.expect_err("panic 必须被捕获");
        assert!(message.contains("boom"));
        assert!(message.contains("底层炸了"));

        // 正常路径原样透传。
        assert_eq!(panic_guard("ok", || 7u32).unwrap(), 7);

        // 结构化错误 JSON：字段齐全、ok=false，绝不空响应。
        let body: Value = serde_json::from_str(&context_capture_error("boom").body).unwrap();
        assert_eq!(body["ok"], json!(false));
        assert_eq!(body["error"], json!("boom"));
        assert_eq!(body["screenHash"], json!(""));
        assert_eq!(body["hammingDistance"], json!(DHASH_FIRST_FRAME_DISTANCE));
        assert_eq!(body["screenUnchanged"], json!(false));
        assert_eq!(body["staticStreak"], json!(0));
    }
}
