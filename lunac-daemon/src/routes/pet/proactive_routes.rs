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
pub(super) const CAPTURE_EXCERPT_MAX_CHARS: usize = 260;
/// ROI 单边像素上限（与 `screenshot_native` 的坏参数护栏同口径）。
pub(super) const CAPTURE_RECT_MAX_SIDE: i64 = 16_384;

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

/// OCR 行清洗：压缩空白、丢掉纯符号噪点、行级去重，最后截到字数上限。
pub(super) fn clean_ocr_excerpt(lines: &[String]) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut total = 0usize;
    for raw in lines {
        let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() || !line.chars().any(|ch| ch.is_alphanumeric()) {
            continue;
        }
        if kept.iter().any(|existing| existing == &line) {
            continue;
        }
        total += line.chars().count();
        kept.push(line);
        if total >= CAPTURE_EXCERPT_MAX_CHARS {
            break;
        }
    }
    kept.join("\n")
        .chars()
        .take(CAPTURE_EXCERPT_MAX_CHARS)
        .collect()
}

/// `POST /api/pet/context/capture` — 真看屏 ROI WinRT OCR 采集。
///
/// 请求体可带 `{ "rect": { "x", "y", "w", "h" } }`（物理像素，缺省取光标所在显示器）。
/// 抓屏复用 `screenshot_native` 的 `GET /api/tools/screenshot/capture`（原生 BitBlt），
/// BMP 落临时文件后交给 `lunac_core::ocr::recognize_image`（本地 WinRT，0 Token），
/// 临时文件用完立刻删除。任何失败都静默回空摘录，绝不打断主动链路。
pub(super) fn context_capture(root: &Path, body: &[u8]) -> Response {
    let empty = || Response::ok(json!({ "ok": true, "ocrExcerpt": "", "charCount": 0 }));
    let payload = body_json(body).unwrap_or_else(|_| json!({}));
    let target = match parse_capture_rect_value(payload.get("rect")) {
        Some((x, y, w, h)) => {
            format!("/api/pet/context/capture?x={x}&y={y}&w={w}&h={h}")
        }
        None => "/api/pet/context/capture".to_string(),
    };
    let captured = super::super::screenshot_native::dispatch(root, "GET", "capture", &target, &[]);
    let Some(bmp) = captured.binary.filter(|bytes| !bytes.is_empty()) else {
        return empty();
    };
    let tmp = std::env::temp_dir().join(format!(
        "lunac-pet-roi-{}-{}.bmp",
        std::process::id(),
        unix_millis()
    ));
    if std::fs::write(&tmp, &bmp).is_err() {
        return empty();
    }
    let recognized = lunac_core::ocr::recognize_image(root, &tmp.display().to_string(), "chs");
    let _ = std::fs::remove_file(&tmp);
    let excerpt = match recognized {
        Ok(lines) => clean_ocr_excerpt(&lines),
        Err(_) => String::new(),
    };
    let char_count = excerpt.chars().count();
    Response::ok(json!({
        "ok": true,
        "ocrExcerpt": excerpt,
        "charCount": char_count,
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
/// 追加到 `config/pet/personas.json` 对应人格的 `prompt` 字段末尾（只改 `prompt`，
/// 不动任何其他字段），并从待审池删除该条。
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
    let merged_prompt = if previous.is_empty() {
        suggestion
    } else {
        format!("{previous}\n{suggestion}")
    };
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
        assert_eq!(value["prompt"], "毒舌提示词\n回复时少一点说教");

        let store: Value =
            serde_json::from_str(&std::fs::read_to_string(&personas_path).unwrap()).unwrap();
        let personas = store["personas"].as_array().unwrap();
        let gentle = personas.iter().find(|p| p["id"] == "gentle").unwrap();
        let sharp = personas.iter().find(|p| p["id"] == "sharp").unwrap();
        assert_eq!(gentle["prompt"], "温柔提示词");
        assert_eq!(sharp["prompt"], "毒舌提示词\n回复时少一点说教");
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
        assert_eq!(value["prompt"], "多给具体建议");
    }
}
