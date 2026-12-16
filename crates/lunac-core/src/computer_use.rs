// app-flutter/rust/src/computer_use.rs
// 后台 ComputerUse 会话的**宿主侧**视图（CMD-041，2026-12-30）。
//
// 分工很简单，但必须说清：**写**那些文件的是 `agent.exe`（`core-agent/src/computer_use.rs`），
// **读**它们的才是本模块。宿主进程不持有任何 CDP 连接、不知道浏览器在哪、也不需要知道 ——
// 它只看 `<temp>/lunac-cu/<session_id>/` 下的四个文件：
//
//   · `latest.json`       帧摘要 + 会话状态（预览窗据此渲染标题 / 元素列表 / 时间戳）
//   · `latest.jpg`        最近一帧（预览窗直接显示）
//   · `control.json`      `{"paused":bool,"takeover":bool}` —— 人在预览画布上点了「暂停 / 接管」
//   · `control_queue.jsonl` 每行一条人要转给 agent 的输入（click / type / key / scroll）
//
// 为什么用文件而不是共享内存：agent 是**另一个进程**，而且可能是单发模式（跑完就退）。
// 文件是唯一在「对方随时可能不在」的情况下仍然成立的契约 —— 而且坏掉时能看到现场。
//
// 安全上只有一件事要做对：`session_id` 与 `framePath` 都会变成文件系统路径。
// 两条判据都是白名单（不是过滤危险字符）：`session_id` 必须 `[a-zA-Z0-9_-]{1,32}`，
// `framePath` 必须**严格落在**该会话目录之内。写错一个字符，预览窗就成了读任意文件的入口。

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// 会话目录名（与 `core-agent` 侧同一个常量：两边的唯一契约就是这两个字符串）。
const SESSION_ROOT_NAME: &str = "lunac-cu";
const FRAME_JSON: &str = "latest.json";
const CONTROL_JSON: &str = "control.json";
const CONTROL_QUEUE: &str = "control_queue.jsonl";

/// `control_queue.jsonl` 的保留上限。与 `core-agent` 的读侧同数：
/// 写侧不限、读侧截断，会让「用户连续点了 70 下」变成一个静默丢输入的 bug。
const CONTROL_QUEUE_MAX_LINES: usize = 64;

/// 列表最多返回多少条会话。预览窗只是列标签，20 条已经远超实际（上限 4 个活会话）。
const MAX_LISTED: usize = 20;

/// `session_id` 只允许 `[a-zA-Z0-9_-]{1,32}`。
///
/// 与会写那一侧（`core-agent`）**各有一份实现**，这是刻意的：两边是两个独立的 crate，
/// 共享一份就得抽出第三个 crate（本命令**零新 crate**）。两份必须同时改 ——
/// 单测在两边都钉了同一组正反例。
pub fn valid_session_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 32
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

/// `<temp>/lunac-cu`（不做 IO）。
pub fn session_root() -> PathBuf {
    std::env::temp_dir().join(SESSION_ROOT_NAME)
}

/// 某个会话的目录；`None` = `session_id` 非法。
pub fn session_dir(id: &str) -> Option<PathBuf> {
    if !valid_session_id(id) {
        return None;
    }
    Some(session_root().join(id))
}

/// `path` 是否**严格**落在 `root` 之内（要求两者都已是绝对路径）。
fn strictly_inside(path: &Path, root: &Path) -> bool {
    let Ok(rest) = path.strip_prefix(root) else {
        return false;
    };
    !rest.as_os_str().is_empty()
        && !rest
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
}

/// 原子写：`<name>.tmp` → `rename`。
///
/// 控制文件会被 agent 那边每 ~120ms 轮询一次；`File::create` + `write_all` 会让它读到半个
/// JSON。解析失败在那边是「当默认值」（不暂停），**恰好**是危险方向：用户点了暂停，
/// agent 却因为读到半截文件而继续动手。
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("写不了 {}：{e}", tmp.display()))?;
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("原子替换 {} 失败：{e}", path.display())
    })
}

// ── 双通道自动路由（Phase 8 · Wave P8-1 系统 A）──────────────────

/// 一次 ComputerUse 会话走哪条操控通道。
///
/// 「外合内分」：对模型 / 界面上只有一个 `ComputerUse` 工具，内部按目标自动分派 ——
///   · `Web`     走 CDP + AXTree，后台无头独立运行，**不抢键鼠、不抢前台窗口**；
///   · `Desktop` 走 Windows UIA + 透明覆层，真的在用户桌面上动手（需要急停）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlChannel {
    Web,
    Desktop,
}

impl ControlChannel {
    /// 写进会话元数据 JSON 的字符串（与前端 `session.channel ?? "web"` 同口径）。
    pub fn as_str(self) -> &'static str {
        match self {
            ControlChannel::Web => "web",
            ControlChannel::Desktop => "desktop",
        }
    }
}

/// 常见顶级域白名单：用来把「`example.com/docs`」这种**裸域名**也认成 URL，
/// 同时不把「`index.html`」「`report.txt`」这种文件名误判成网页。
const WEB_TLDS: &[&str] = &[
    "com", "cn", "net", "org", "io", "dev", "app", "co", "edu", "gov", "me", "ai", "test", "local",
    "info", "tv", "xyz", "top", "site", "rs", "sh", "cloud", "page",
];

/// 裸域名（可带端口 / 路径）判定。纯字符串，不做 DNS、不发请求。
fn looks_like_domain_url(target: &str) -> bool {
    if target.is_empty() || target.chars().any(char::is_whitespace) {
        return false;
    }
    // 带路径分隔符的反斜杠一定不是 URL（那是 Windows 路径）。
    if target.starts_with('/') || target.contains('\\') {
        return false;
    }
    let authority = target
        .split(|c| c == '/' || c == '?' || c == '#')
        .next()
        .unwrap_or("");
    // 盘符 `C:/…` ⇒ 本地路径，不是域名。
    if authority.len() == 2 && authority.as_bytes()[1] == b':' {
        return false;
    }
    let host = authority.split(':').next().unwrap_or("");
    let host = host.trim_start_matches("www.");
    if host.is_empty() {
        return false;
    }
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let Some((_, tld)) = host.rsplit_once('.') else {
        return false;
    };
    if tld.is_empty() || !tld.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    WEB_TLDS.iter().any(|known| (*known).eq_ignore_ascii_case(tld))
}

/// 按目标字符串确定通道。**确定性**：同样的输入永远给同样的答案，方便单测钉住。
///
/// `Web`：`http://` / `https://` / `about:` / `chrome://` / 裸域名 URL；
/// `Desktop`：本机程序路径、窗口标题、以及**空目标**（没什么可导航的，只能在桌面上找窗口）。
pub fn route_target_channel(target: &str) -> ControlChannel {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return ControlChannel::Desktop;
    }
    let lower = trimmed.to_ascii_lowercase();
    for scheme in ["http://", "https://", "about:", "chrome://"] {
        if lower.starts_with(scheme) {
            return ControlChannel::Web;
        }
    }
    if looks_like_domain_url(trimmed) {
        return ControlChannel::Web;
    }
    ControlChannel::Desktop
}

/// 从一份会话元数据推出它的通道。
///
/// 优先级：显式的 `channel` 字段 > `target` / `url` 路由结果 > 默认 `Web`
/// （现有会话都是无头浏览器会话，缺字段时按 `web` 解释）。
///
/// `title` 不参与路由：浏览器会话同样带标题（`Example` / `Sign in`），
/// 拿它判通道会把网页会话误判成桌面。
pub fn channel_for_manifest(manifest: &Value) -> ControlChannel {
    if let Some(existing) = manifest.get("channel").and_then(Value::as_str) {
        match existing.trim().to_ascii_lowercase().as_str() {
            "web" => return ControlChannel::Web,
            "desktop" => return ControlChannel::Desktop,
            _ => {}
        }
    }
    // 只看 `target` / `url`：`title` 不能定通道 —— 浏览器会话一样有标题
    // （「Example」这种），拿它路由会把网页会话误判成桌面。
    let target = manifest
        .get("target")
        .and_then(Value::as_str)
        .or_else(|| manifest.get("url").and_then(Value::as_str))
        .unwrap_or("");
    if target.trim().is_empty() {
        return ControlChannel::Web;
    }
    route_target_channel(target)
}

/// 把 `"channel": "web" | "desktop"` 补进元数据（已有合法值则规范化覆盖）。
fn insert_channel(manifest: &mut Value) {
    let channel = channel_for_manifest(manifest);
    if let Some(obj) = manifest.as_object_mut() {
        obj.insert("channel".to_string(), json!(channel.as_str()));
    }
}

// ── 列表 ────────────────────────────────────────────────────────

/// 列出 `<temp>/lunac-cu/*/latest.json`，按 `updatedAtMs` 倒序。
///
/// 目录不存在 = 从来没有会话 ⇒ 回一个空列表（**不是**错误：预览窗会每秒问一次，
/// 「还没人用过」不该让界面弹红字）。
pub fn list_json() -> String {
    list_sessions().to_string()
}

/// 一行清单是否已经是「关掉」的终态（`closed` / `exited` / `stopped`）。
/// 与前端 `isActiveComputerUseSession` 同一口径；Rust 侧先过滤，
/// 预览窗就不会再收到 `m6gate*` / `m6blocked` 这类已关闭的尸体标签。
fn is_closed_row(row: &Value) -> bool {
    let status = row
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(status.as_str(), "closed" | "exited" | "stopped")
}

fn list_sessions() -> Value {
    let root = session_root();
    let mut items: Vec<Value> = Vec::new();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return json!({ "ok": true, "sessions": [] });
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !valid_session_id(&name) {
            // 目录名不合规 = 不是我们建的（或被人塞进来的）。列出来只会误导，
            // 而且预览窗点它就走 `frame_json` ⇒ 直接跳过。
            continue;
        }
        let manifest_path = entry.path().join(FRAME_JSON);
        let Ok(text) = std::fs::read_to_string(&manifest_path) else {
            continue;
        };
        let Ok(manifest) = serde_json::from_str::<Value>(&text) else {
            // 半截 / 坏掉的清单：跳过这一条，不影响别的会话。
            continue;
        };
        let mut row = manifest;
        if let Some(obj) = row.as_object_mut() {
            // 以目录名为准：`sessionId` 字段是 agent 写的，坏掉时用它会让标签点不开。
            obj.insert("sessionId".to_string(), json!(name));
        }
        // 与 `frame_json` 同一条合并：列表也每秒重拉一次，漏了这里，
        // 标签页上的「已暂停 / 已接管」会跟着 350ms 一次的帧轮询一起闪回「代理中」。
        merge_control(&mut row, &entry.path().join(CONTROL_JSON));
        insert_channel(&mut row);
        // 关掉就是关掉：`closed` 会话（含 `close_requested` —— 上面刚合并成 closed）
        // 绝不进列表。留着只会让预览窗永远挂一排点不开的尸体标签。
        if is_closed_row(&row) {
            continue;
        }
        items.push(row);
    }
    items.sort_by(|a, b| {
        let av = a.get("updatedAtMs").and_then(Value::as_u64).unwrap_or(0);
        let bv = b.get("updatedAtMs").and_then(Value::as_u64).unwrap_or(0);
        bv.cmp(&av)
    });
    items.truncate(MAX_LISTED);
    json!({ "ok": true, "sessions": items })
}

// ── 单帧 ────────────────────────────────────────────────────────

/// 把 `control.json` 的权威状态合进一份清单（宿主侧独占的两个读取口都走它）。
///
/// 为什么必须合并：`paused` / `takeover` 的**唯一**写侧是宿主的 `control_json`，
/// 而 `latest.json` 由 `core-agent` 写 —— 它从来不含这两项。预览窗每 ~350ms 轮询
/// 一次 `frame_json`，若这里原样转发清单，用户刚点的「暂停代理 / 人工接管」
/// 会在下一帧被读回 `false`。所以清单里这两项以 `control.json` 为准。
///
/// `latest.json` 里还带着这两项时（旧版 agent）同样以 control 为准：
/// 一份状态只有一个来源，才不会有「两个地方打架，谁晚归谁赢」。
/// `close_requested` ⇒ `status: "closed"`，与 agent 收摊时自己写的终态一致。
fn merge_control(manifest: &mut Value, control_path: &Path) {
    let Some(obj) = manifest.as_object_mut() else {
        // 数组 / 标量清单没有可合的地方，原样放过。
        return;
    };
    let control = read_control(control_path);
    obj.insert("paused".to_string(), json!(control.paused));
    obj.insert("takeover".to_string(), json!(control.takeover));
    if control.close_requested {
        // 与 agent 收摊时自己写的终态同一个值：`ComputerUseSession.status` 读到它就停轮询。
        obj.insert("status".to_string(), json!("closed"));
    }
}

/// 某会话的 `latest.json`（原样返回，另附 `ok`）。
///
/// 校验 `framePath` 严格落在会话目录内：预览窗会拿它去**显示图片**，
/// 而 `framePath` 来自磁盘上的 JSON 文件 —— 那个文件理论上可以被别的东西改。
pub fn frame_json(session_id: &str) -> String {
    let Some(dir) = session_dir(session_id) else {
        return json!({ "ok": false, "error": format!("非法的会话号 {session_id:?}") }).to_string();
    };
    let path = dir.join(FRAME_JSON);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return json!({
            "ok": false,
            "sessionId": session_id,
            "error": "该会话还没有帧（agent 可能还没跑到第一次截屏）",
        })
        .to_string();
    };
    let Ok(mut manifest) = serde_json::from_str::<Value>(&text) else {
        return json!({
            "ok": false,
            "sessionId": session_id,
            "error": "latest.json 损坏（agent 正在重写，稍后再取）",
        })
        .to_string();
    };
    // `framePath` 边界：不合规就**抹掉**这一项并说明原因，而不是整体失败 ——
    // 预览窗仍然能显示标题 / 状态，只是没有图。
    if let Some(frame) = manifest.get("framePath").and_then(Value::as_str) {
        let frame_path = PathBuf::from(frame);
        let root = dir.canonicalize().unwrap_or_else(|_| dir.clone());
        let ok = frame_path
            .canonicalize()
            .map(|p| strictly_inside(&p, &root))
            .unwrap_or(false);
        if !ok {
            if let Some(obj) = manifest.as_object_mut() {
                obj.remove("framePath");
                obj.insert("frameRejected".to_string(), json!(true));
            }
        }
    }
    // 暂停 / 接管以 `control.json` 为准：不放这一步，用户点完 350ms 就被下一帧盖回 false。
    merge_control(&mut manifest, &dir.join(CONTROL_JSON));
    // 通道：界面的「网页 / 桌面」小徽章与迷你地址栏的显隐都看它。
    insert_channel(&mut manifest);
    if let Some(obj) = manifest.as_object_mut() {
        obj.insert("ok".to_string(), json!(true));
        obj.insert("sessionId".to_string(), json!(session_id));
    }
    manifest.to_string()
}

// ── 控制 ────────────────────────────────────────────────────────

/// 人在预览画布上的一次操作。
///
/// 分成两类，语义完全不同，**不能合并**：
///   · 状态类（`pause` / `resume` / `takeover` / `release`）⇒ 直接写 `control.json`，
///     agent 每轮轮询都会看到，立刻生效（这就是「接管」的全部实现）；
///   · 输入类（`click` / `type` / `key` / `scroll`）⇒ 追加到 `control_queue.jsonl`，
///     由 agent 的会话工作线程执行 —— 宿主没有 CDP 连接，只能排队。
/// `close` 是状态类：写 `control.json` 并标 `close_requested`，agent 读到就收摊。
pub fn control_json(session_id: &str, action_json: &str) -> String {
    let Some(dir) = session_dir(session_id) else {
        return json!({ "ok": false, "error": format!("非法的会话号 {session_id:?}") }).to_string();
    };
    if !dir.is_dir() {
        return json!({
            "ok": false,
            "sessionId": session_id,
            "error": "会话不存在（agent 还没 start，或已经 close）",
        })
        .to_string();
    }
    let Ok(action) = serde_json::from_str::<Value>(action_json) else {
        return json!({ "ok": false, "error": "控制请求不是合法 JSON" }).to_string();
    };
    // 两种写法都收：`{"action":"pause"}` 与预览画布常发的 `{"type":"pause"}`。
    let kind = action
        .get("action")
        .or_else(|| action.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let control_path = dir.join(CONTROL_JSON);
    let mut control = read_control(&control_path);
    let mut closed_now = false;
    match kind.as_str() {
        "pause" => control.paused = true,
        "resume" => {
            control.paused = false;
            // `resume` 同时释放接管位：否则「暂停 + 接管」之后 agent 永远动不了
            // （两条独立开关本身就是个陷阱）。
            control.takeover = false;
        }
        "takeover" => control.takeover = true,
        "release" => control.takeover = false,
        "close" => {
            // 用一个独立字段而不是复用 `paused`：`close` 与「暂停」在 agent 侧是
            // 两条不同的路径（一条收摊、一条等）。混用会让「关掉」变成「卡住」。
            control.close_requested = true;
            control.paused = false;
            control.takeover = false;
            closed_now = true;
        }
        "click" | "type" | "key" | "scroll" | "navigate" | "back" | "forward" | "reload" => {
            // 输入类：排队。`sessionId` 由这里补上，防止调用方漏填时队列里出现无主条目。
            let mut queued = action.clone();
            if let Some(obj) = queued.as_object_mut() {
                obj.insert("action".to_string(), json!(kind));
                obj.insert("sessionId".to_string(), json!(session_id));
            }
            if let Err(e) = append_queue(&dir.join(CONTROL_QUEUE), &queued) {
                return json!({ "ok": false, "error": e }).to_string();
            }
            return json!({
                "ok": true,
                "sessionId": session_id,
                "action": kind,
                "queued": true,
            })
            .to_string();
        }
        "" => {
            return json!({
                "ok": false,
                "error": "控制请求缺少 action（pause / resume / takeover / release / close / \
                          click / type / key / scroll / navigate / back / forward / reload）",
            })
            .to_string()
        }
        other => {
            return json!({
                "ok": false,
                "error": format!("未知的控制动作 {other:?}"),
            })
            .to_string()
        }
    }
    if let Err(e) = write_atomic(&control_path, control.to_json().to_string().as_bytes()) {
        return json!({ "ok": false, "error": e }).to_string();
    }
    // 关掉即销毁：`close` 一落盘就把会话目录删掉 —— 列表、单帧、队列全部消失，
    // 界面再也不会读到「已关闭但还在」的尸体标签。删不掉（agent 还开着文件）不算错误：
    // `list_sessions` 那边还有 `is_closed_row` 兜底过滤。
    if closed_now {
        let _ = std::fs::remove_dir_all(&dir);
    }
    json!({
        "ok": true,
        "sessionId": session_id,
        "action": kind,
        "control": control.to_json(),
    })
    .to_string()
}

/// `control.json` 的三态（比 `core-agent` 那边多一个 `close_requested`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ControlState {
    paused: bool,
    takeover: bool,
    close_requested: bool,
}

impl ControlState {
    fn from_value(value: &Value) -> Self {
        Self {
            paused: value.get("paused").and_then(Value::as_bool).unwrap_or(false),
            takeover: value.get("takeover").and_then(Value::as_bool).unwrap_or(false),
            close_requested: value
                .get("close_requested")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }

    fn to_json(self) -> Value {
        json!({
            "paused": self.paused,
            "takeover": self.takeover,
            "close_requested": self.close_requested,
        })
    }
}

/// 读 `control.json`；缺失 / 损坏 ⇒ 默认（不暂停）。
fn read_control(path: &Path) -> ControlState {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .map(|value| ControlState::from_value(&value))
        .unwrap_or_default()
}

/// 追加一条到 `control_queue.jsonl`，超过上限从头部截断。
fn append_queue(path: &Path, action: &Value) -> Result<(), String> {
    let mut lines: Vec<String> = std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect();
    lines.push(action.to_string());
    if lines.len() > CONTROL_QUEUE_MAX_LINES {
        let drop_n = lines.len() - CONTROL_QUEUE_MAX_LINES;
        lines.drain(..drop_n);
    }
    let mut body = lines.join("\n");
    body.push('\n');
    // 用原子写而不是 append：截断那一步必须与新增一起生效，
    // 否则中间态会是一个「多了 60 行」的队列。
    write_atomic(path, body.as_bytes())
}

// ── 单元测试 ────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// 一个隔离的临时根：**不碰真的 `<temp>/lunac-cu`**（那里可能有 agent 正在写的会话）。
    ///
    /// 靠 `std::env::temp_dir()` 的会话目录是不可重定向的（`session_root` 用系统 temp），
    /// 所以测试里所有落盘断言都走这条辅助函数自己拼的目录，只测纯逻辑与文件操作。
    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-cu-host-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn session_id_whitelist_matches_the_agent_side() {
        for ok in ["default", "a", "A_1-2", &"x".repeat(32)] {
            assert!(valid_session_id(ok), "{ok:?} 应被接受");
        }
        for bad in ["", &"x".repeat(33), "../etc", "a/b", "a\\b", "a.b", "会话"] {
            assert!(!valid_session_id(bad), "{bad:?} 应被拒绝");
        }
    }

    #[test]
    fn session_dir_never_escapes_the_temp_root() {
        assert!(session_dir("../x").is_none());
        assert!(session_dir("a/b").is_none());
        let dir = session_dir("ok-1").unwrap_or_default();
        assert!(dir.starts_with(session_root()));
        assert!(dir.ends_with("ok-1"));
        assert!(session_root().ends_with(SESSION_ROOT_NAME));
    }

    #[test]
    fn strictly_inside_rejects_root_itself_and_siblings() {
        let root = Path::new(r"D:\temp\lunac-cu\abc");
        assert!(strictly_inside(&root.join("latest.jpg"), root));
        assert!(!strictly_inside(root, root));
        assert!(!strictly_inside(Path::new(r"D:\temp\lunac-cu\abcd\x.jpg"), root));
        assert!(!strictly_inside(&root.join("..").join("def.jpg"), root));
    }

    #[test]
    fn bad_session_id_is_rejected_before_touching_disk() {
        let out = frame_json("../../windows/win.ini");
        assert!(out.contains("\"ok\":false"), "实得 {out}");
        let out = control_json("../x", r#"{"action":"pause"}"#);
        assert!(out.contains("\"ok\":false"), "实得 {out}");
    }

    #[test]
    fn missing_session_is_reported_not_panicked() {
        // 一个几乎不可能存在的会话号：只要不 panic、明确说「没有帧」即可。
        let out = frame_json("no-such-session-zz");
        assert!(out.contains("\"ok\":false"), "实得 {out}");
        let out = control_json("no-such-session-zz", r#"{"action":"pause"}"#);
        assert!(out.contains("\"ok\":false"), "实得 {out}");
    }

    #[test]
    fn list_is_empty_and_not_an_error_when_nothing_ran() {
        // 目录不存在 / 空都必须是 ok:true + 空表（预览窗每秒问一次）。
        let out = list_json();
        assert!(out.contains("\"ok\":true"), "实得 {out}");
        assert!(out.contains("\"sessions\":["), "实得 {out}");
    }

    #[test]
    fn control_roundtrip_pause_resume_takeover_release() {
        let dir = temp_root("ctl");
        let path = dir.join(CONTROL_JSON);
        // 直接测状态机（不经过全局 temp 根）。
        let mut control = read_control(&path);
        assert_eq!(control, ControlState::default(), "缺失时默认不暂停");
        control.paused = true;
        write_atomic(&path, control.to_json().to_string().as_bytes()).unwrap_or(());
        assert!(read_control(&path).paused);
        control.takeover = true;
        write_atomic(&path, control.to_json().to_string().as_bytes()).unwrap_or(());
        let back = read_control(&path);
        assert!(back.paused && back.takeover);
        // 损坏的文件不能把状态读成「暂停」，也不能 panic。
        let _ = std::fs::write(&path, "{not json");
        assert_eq!(read_control(&path), ControlState::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn control_state_parses_all_three_flags() {
        let state = ControlState::from_value(&json!({
            "paused": true, "takeover": true, "close_requested": true
        }));
        assert!(state.paused && state.takeover && state.close_requested);
        let json = state.to_json();
        assert_eq!(json.get("close_requested").and_then(Value::as_bool), Some(true));
        // 缺字段 ⇒ false（不是 null，也不是整体失败）。
        let sparse = ControlState::from_value(&json!({}));
        assert_eq!(sparse, ControlState::default());
    }

    #[test]
    fn queue_is_bounded_and_keeps_the_tail() {
        let dir = temp_root("queue");
        let path = dir.join(CONTROL_QUEUE);
        for i in 0..(CONTROL_QUEUE_MAX_LINES + 7) {
            append_queue(&path, &json!({ "action": "click", "x": i })).unwrap_or(());
        }
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(lines.len(), CONTROL_QUEUE_MAX_LINES, "必须从头部截断");
        // 最后一条必须是最后写进去的：丢掉用户最后一次点击是最糟的失败方式。
        let last: Value = serde_json::from_str(lines.last().copied().unwrap_or("null"))
            .unwrap_or(Value::Null);
        assert_eq!(
            last.get("x").and_then(Value::as_i64),
            Some((CONTROL_QUEUE_MAX_LINES + 6) as i64)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_leaves_no_temp_file_behind() {
        let dir = temp_root("atom");
        let path = dir.join(CONTROL_JSON);
        write_atomic(&path, b"one").unwrap_or(());
        write_atomic(&path, b"two").unwrap_or(());
        assert_eq!(std::fs::read_to_string(&path).unwrap_or_default(), "two");
        assert!(!dir.join("control.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 轮询不能把用户刚点的「暂停 / 接管」冲掉。
    ///
    /// 现场：`latest.json` 由 `core-agent` 写，**从来不含** `paused` / `takeover`
    /// （那两项只存在于宿主的 `control.json`）；而预览窗每 ~350ms 拉一次
    /// `frame_json`。所以这条测试的判据不是「合并逻辑跑过」，而是
    /// **在 `latest.json` 明确不含这两项的前提下**，两个读取口都还得读出 true。
    ///
    /// 用真 `frame_json` / `list_json`（拿 `list_sessions` 的原始 JSON 断言，
    /// 避开字符串里的引号转义）：这两条路径自己拼会话目录，造不出假的 `<temp>/lunac-cu`。
    /// 会话号带 pid + 微秒，同进程内唯一；**必须 ≤32 字符**，否则自己就被白名单挡掉。
    #[test]
    fn paused_and_takeover_survive_polling_without_the_keys_in_latest_json() {
        let id = format!(
            "cu-poll-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_micros())
                .unwrap_or(0)
        );
        assert!(valid_session_id(&id), "测试用的会话号必须自己先过白名单：{id}");
        let dir = match session_dir(&id) {
            Some(dir) => dir,
            None => panic!("会话号非法：{id}"),
        };
        let _ = std::fs::create_dir_all(&dir);
        // agent 写的清单：没有任何 paused / takeover。
        let manifest = json!({
            "sessionId": id,
            "status": "live",
            "url": "https://example.com/",
            "updatedAtMs": 1_700_000_000_000u64,
            "elements": [],
        });
        assert!(manifest.get("paused").is_none() && manifest.get("takeover").is_none());
        let _ = std::fs::write(dir.join(FRAME_JSON), manifest.to_string());

        let frame_flags = || {
            let parsed: Value = serde_json::from_str(&frame_json(&id)).unwrap_or(Value::Null);
            assert_eq!(parsed.get("ok").and_then(Value::as_bool), Some(true), "帧读取失败");
            (
                parsed.get("paused").and_then(Value::as_bool),
                parsed.get("takeover").and_then(Value::as_bool),
            )
        };
        let list_flags = || {
            let sessions = list_sessions()
                .get("sessions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let row = match sessions
                .iter()
                .find(|row| row.get("sessionId").and_then(Value::as_str) == Some(id.as_str()))
            {
                Some(row) => row.clone(),
                None => panic!("列表里没有会话 {id}"),
            };
            (
                row.get("paused").and_then(Value::as_bool),
                row.get("takeover").and_then(Value::as_bool),
            )
        };

        // 还没人操作 ⇒ 两项都必须显式给出 false（不是缺键，界面靠它翻按钮文字）。
        assert_eq!(frame_flags(), (Some(false), Some(false)), "初始帧");
        assert_eq!(list_flags(), (Some(false), Some(false)), "初始列表");

        // 与预览画布同一条路径：走真 `control_json` 写 control.json。
        control_json(&id, r#"{"action":"takeover"}"#);
        assert_eq!(frame_flags(), (Some(false), Some(true)), "接管后第一帧");
        assert_eq!(list_flags(), (Some(false), Some(true)), "接管后列表");

        control_json(&id, r#"{"action":"pause"}"#);
        // 连拉三次 = 模拟 350ms 轮询：状态不许在第二帧回落。
        for round in 0..3 {
            assert_eq!(
                frame_flags(),
                (Some(true), Some(true)),
                "第 {round} 次轮询把状态冲掉了"
            );
            assert_eq!(list_flags(), (Some(true), Some(true)), "第 {round} 次列表轮询");
        }

        // close ⇒ 关掉即销毁：目录被删、两个口都不再交出这条会话。
        let closed: Value =
            serde_json::from_str(&control_json(&id, r#"{"action":"close"}"#)).unwrap_or(Value::Null);
        assert_eq!(closed.get("ok").and_then(Value::as_bool), Some(true), "close 应当成功");
        let parsed: Value = serde_json::from_str(&frame_json(&id)).unwrap_or(Value::Null);
        assert_ne!(
            parsed.get("status").and_then(Value::as_str),
            Some("live"),
            "关掉之后单帧口不该再给出活着的会话"
        );
        let sessions = list_sessions()
            .get("sessions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // 已关闭的会话绝不出现在列表里（不再给界面塞 m6gate* 那样的尸体标签）。
        let listed = sessions
            .iter()
            .any(|row| row.get("sessionId").and_then(Value::as_str) == Some(id.as_str()));
        assert!(!listed, "已关闭的会话还留在列表里");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `latest.json` 里写着终态的会话同样不许进列表 —— 哪怕目录还在
    /// （agent 自己收摊、或者老版本残留的 `m6gate1` / `m6blocked`）。
    ///
    /// 与上一条测试同一个口径：会话号带 pid + 微秒，且 **≤32 字符**
    /// （`cu-off-` + 6 位 pid + `-` + 12 位微秒 = 29）。
    #[test]
    fn list_drops_sessions_that_already_wrote_a_closed_status() {
        let id = format!(
            "cu-off-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_micros())
                .unwrap_or(0)
        );
        assert!(valid_session_id(&id), "测试用的会话号必须自己先过白名单：{id}");
        let session = match session_dir(&id) {
            Some(dir) => dir,
            None => panic!("会话号非法：{id}"),
        };
        let _ = std::fs::create_dir_all(&session);
        let manifest = json!({
            "sessionId": id,
            "title": "m6blocked",
            "status": "closed",
            "url": "https://stale.test/",
            "updatedAtMs": 1_700_000_000_000u64,
            "elements": [],
        });
        let _ = std::fs::write(session.join(FRAME_JSON), manifest.to_string());

        let sessions = list_sessions()
            .get("sessions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert!(
            !sessions
                .iter()
                .any(|row| row.get("sessionId").and_then(Value::as_str) == Some(id.as_str())),
            "closed 记录被塞回了列表"
        );

        let _ = std::fs::remove_dir_all(&session);
    }

    #[test]
    fn unknown_control_action_is_rejected_with_the_list() {
        let dir = temp_root("unknown");
        // 用真会话目录会污染全局 temp，所以这里只断言「不在合法集合里」的判据：
        // 一个合法但不存在会话的 id ⇒ 先被 `is_dir()` 拒，措辞里要说清原因。
        let out = control_json("legal-but-absent", r#"{"action":"teleport"}"#);
        assert!(out.contains("\"ok\":false"), "实得 {out}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── Phase 8 · Wave P8-1：双通道自动路由 ────────────────────────

    #[test]
    fn route_urls_and_bare_domains_to_the_web_channel() {
        for target in [
            "https://example.com/",
            "http://localhost:3000/docs",
            "HTTPS://Example.COM/Path",
            "about:blank",
            "about:config",
            "chrome://settings",
            "example.com",
            "example.com/login?next=/home",
            "www.rust-lang.org",
            "docs.rs/serde",
            "localhost:8080",
        ] {
            assert_eq!(
                route_target_channel(target),
                ControlChannel::Web,
                "{target} 应走网页通道（CDP/AXTree，不抢键鼠）"
            );
        }
    }

    #[test]
    fn route_paths_titles_and_empty_targets_to_the_desktop_channel() {
        for target in [
            "",
            "   ",
            r"C:\Windows\System32\notepad.exe",
            "C:/Program Files/app/app.exe",
            "D:\\work\\lunac",
            "记事本",
            "未命名 - 记事本",
            "计算器",
            "main.rs - Visual Studio Code",
            "index.html",
            "report.txt",
            "\\\\fileserver\\share",
        ] {
            assert_eq!(
                route_target_channel(target),
                ControlChannel::Desktop,
                "{target:?} 应走桌面通道（UIA + 透明覆层）"
            );
        }
    }

    #[test]
    fn manifest_channel_defaults_to_web_and_honours_explicit_values() {
        // 现有无头浏览器会话：没有 channel 字段、也没有可路由的目标 ⇒ 默认 web。
        let mut legacy = json!({ "sessionId": "cu-1", "status": "live" });
        insert_channel(&mut legacy);
        assert_eq!(legacy.get("channel").and_then(Value::as_str), Some("web"));

        // 有 URL 但没有 channel：按目标路由。
        let mut browser = json!({ "sessionId": "cu-2", "url": "https://example.com/" });
        insert_channel(&mut browser);
        assert_eq!(browser.get("channel").and_then(Value::as_str), Some("web"));

        // 桌面会话：agent 显式写 desktop，必须原样保留。
        let mut desktop = json!({ "sessionId": "cu-3", "channel": "desktop", "title": "记事本" });
        insert_channel(&mut desktop);
        assert_eq!(desktop.get("channel").and_then(Value::as_str), Some("desktop"));
        assert_eq!(channel_for_manifest(&desktop), ControlChannel::Desktop);

        // 显式值与目标冲突时以显式值为准（agent 最清楚自己开了什么）。
        let explicit = json!({ "channel": "desktop", "url": "https://example.com/" });
        assert_eq!(channel_for_manifest(&explicit), ControlChannel::Desktop);

        // 只有 title 没有 target/url 的老清单：无法判断 ⇒ 默认 web（保守方向：
        // 网页通道不抢键鼠）。
        assert_eq!(
            channel_for_manifest(&json!({ "title": "记事本", "status": "live" })),
            ControlChannel::Web
        );
        // 有 target 路径（agent 新写的桌面会话清单）⇒ 桌面。
        assert_eq!(
            channel_for_manifest(&json!({ "target": "C:\\Windows\\notepad.exe" })),
            ControlChannel::Desktop
        );

        // 大小写 / 空格都收。
        let messy = json!({ "channel": "  Desktop " });
        assert_eq!(channel_for_manifest(&messy), ControlChannel::Desktop);

        // 没有 url / target / title 的旧清单默认 web。
        assert_eq!(
            channel_for_manifest(&json!({ "sessionId": "cu-4" })),
            ControlChannel::Web
        );
        assert_eq!(ControlChannel::Web.as_str(), "web");
        assert_eq!(ControlChannel::Desktop.as_str(), "desktop");
    }

    #[test]
    fn frame_json_annotates_the_channel_for_both_kinds_of_session() {
        // 走真 `frame_json`（它自己拼系统 temp 下的会话目录）：桌面目标必须被标成 desktop。
        let id = format!(
            "cu-chan-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_micros())
                .unwrap_or(0)
        );
        assert!(valid_session_id(&id), "测试用的会话号必须自己先过白名单：{id}");
        let real_dir = match session_dir(&id) {
            Some(dir) => dir,
            None => panic!("会话号非法：{id}"),
        };
        let _ = std::fs::create_dir_all(&real_dir);

        // 桌面会话（无 url）：agent 写的清单里带 target 路径。
        let manifest = json!({
            "sessionId": id,
            "status": "live",
            "target": "C:\\Windows\\System32\\notepad.exe",
        });
        let _ = std::fs::write(real_dir.join(FRAME_JSON), manifest.to_string());
        let parsed: Value = serde_json::from_str(&frame_json(&id)).unwrap_or(Value::Null);
        assert_eq!(
            parsed.get("channel").and_then(Value::as_str),
            Some("desktop"),
            "程序路径目标必须被标成桌面通道：实得 {parsed}"
        );

        // 同一目录换成 URL ⇒ 立刻按 web 解释（不缓存、不记状态）。
        let manifest = json!({
            "sessionId": id,
            "status": "live",
            "url": "https://example.com/",
        });
        let _ = std::fs::write(real_dir.join(FRAME_JSON), manifest.to_string());
        let parsed: Value = serde_json::from_str(&frame_json(&id)).unwrap_or(Value::Null);
        assert_eq!(
            parsed.get("channel").and_then(Value::as_str),
            Some("web"),
            "URL 目标必须被标成网页通道：实得 {parsed}"
        );

        let _ = std::fs::remove_dir_all(&real_dir);
    }
}
