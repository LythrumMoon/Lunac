//! 桌宠（移植 v1 `app/src/plugins/builtin/pet.ts` 的「窗口 + 形象」那一半）。
//!
//! **v1 的事实**（以源码为准）：
//!   · 配置在**同源 localStorage** 的键 `lunac.pet.v1`（字段见 [`PetConfig`]）；
//!   · 桌宠窗是一个独立、无边框、透明、置顶、不进任务栏的 **WebView 窗口**，
//!     形象由用户导入：图片（png/jpg/webp/gif）或 Live2D `*.model3.json`；
//!   · Live2D 渲染器就是 `<Modules>\pet\engine\live2d-engine.js` + `live2dcubismcore.min.js`。
//!
//! **v2 的落地方式**（debug-only）：本模块在 `lunac_core.dll` 里起一个**专用线程**，
//! 自己建 Win32 透明置顶窗并挂 **WebView2**。原因：`webview_windows` 之类的 Flutter 插件
//! 没有暴露 `ICoreWebView2Controller::put_DefaultBackgroundColor(transparent)`，也不支持
//! 分层窗，硬塞进 Flutter 窗会得到一块白底；直接持有 WebView2 控制器才能拿到 v1 的
//! 「真透明 + 同一份 JS 渲染器」。窗口线程与 Flutter 主线程只通过
//! 「配置文件 + `PostMessage` + 事件队列」通信，不共享任何 COM 指针。
//!
//! 窗口里的 host 页面由 [`HOST_HTML`] 生成，经自定义源 `https://lunac.pet/` 提供：
//!   · `/host.html`                        —— host 页面；
//!   · `/engine/live2d-engine.js`          —— 与 v1 同一份渲染器（`<exe>\Modules\pet\engine\`）；
//!   · `/engine/live2dcubismcore.min.js`   —— Cubism Core（同上）；
//!   · `/fs/<utf8 路径的十六进制>`          —— 用户形象文件（模型目录 / 图片本体）。
//! 三者同源，`fetch` / 纹理加载都不受 `file://` 的 CORS 限制。
//!
//! 安装包零第三方模型资产：本模块不复制、不下载任何模型；引擎文件是 v1 已有的构建产物。

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// 与 v1 `live2d.ts` 的 `PET_SCALE_MIN/MAX` 同值（越界静默回落 1）。
pub const PET_SCALE_MIN: f64 = 0.4;
pub const PET_SCALE_MAX: f64 = 8.0;

/// v1 清单 `window` 段的宽 / 高（逻辑像素）。
pub const PET_WIN_W_DEFAULT: f64 = 320.0;
pub const PET_WIN_H_DEFAULT: f64 = 510.0;
const PET_WIN_W_MIN: f64 = 160.0;
const PET_WIN_W_MAX: f64 = 1000.0;
const PET_WIN_H_MIN: f64 = 250.0;
const PET_WIN_H_MAX: f64 = 1200.0;

/// 配置文件名沿用 v1 的 localStorage 键名 —— 字段可一对一对上，迁移时不丢语义。
pub(crate) const CONFIG_FILE: &str = "lunac.pet.v1.json";

/// 桌宠配置。**字段名与 v1 `PetConfig` 完全一致**（`serde(rename_all = "camelCase")`），
/// 只挑 v2 真正用到的那些；v1 其它字段（expressions / params / proactive / tts / …）经
/// `extra` **原样保留**，读写配置时不会被抹掉。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PetConfig {
    /// 图片形象（绝对路径）。与 `model` 二选一；`model` 非空时优先（与 v1 `loadConfig` 同口径）。
    #[serde(default)]
    pub image: String,
    /// Live2D 模型定义（`*.model3.json` 绝对路径）。
    #[serde(default)]
    pub model: String,
    /// 形象缩放（0.4..8）。图片走 CSS transform，Live2D 走引擎 `setScale`。
    #[serde(default = "one")]
    pub scale: f64,
    /// 形象相对基准位置的像素偏移（v1 里由 Alt+拖动写入；v2 只读回放）。
    #[serde(default)]
    pub offset_x: f64,
    #[serde(default)]
    pub offset_y: f64,
    /// 整体旋转（角度制，−180..180），Live2D 专属。
    #[serde(default)]
    pub rotation: f64,
    /// 鼠标穿透（默认关）。开着时窗口不吃任何鼠标事件 —— 只能在控制台里关掉。
    #[serde(default)]
    pub click_through: bool,
    /// 置顶（v1 清单里恒为置顶；v2 给它一个开关，默认 true）。
    #[serde(default = "yes")]
    pub topmost: bool,
    /// 桌宠窗当前是否显示。
    #[serde(default = "yes")]
    pub visible: bool,
    /// 窗口左上角（**物理像素**）。`None` = 由宿主挑一个默认位置（右下角）。
    #[serde(default)]
    pub pos_x: Option<i32>,
    #[serde(default)]
    pub pos_y: Option<i32>,
    /// 窗口宽 / 高（逻辑像素）。
    #[serde(default = "default_win_w")]
    pub win_w: f64,
    #[serde(default = "default_win_h")]
    pub win_h: f64,
    /// v1 其它配置字段（原样保留）。
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 模型缩放**严格两位小数**（Item 10）。
/// 口径统一在这里：`PetConfig::normalize`、滚轮缩放回写、控制台 `set-config` 都过它，
/// 页面侧再用 `.toFixed(2)` 显示 —— 三处一致才不会被「1.2300000000000002」这种
/// 浮点尾巴污染配置（用户改一次、读一次就看到漂移）。
pub fn round_scale(value: f64) -> f64 {
    if !value.is_finite() {
        return 1.0;
    }
    // 先按 6 位压掉二进制尾巴，再四舍五入到 2 位。
    // 直接 `(v * 100).round() / 100` 会栽在 1.005 这类值上：`1.005 * 100`
    // 实际是 `100.49999999999999`，round 出来是 100 而不是 101。
    let scaled = (value * 100.0 * 1e6).round() / 1e6;
    scaled.round() / 100.0
}

/// 修饰键的固定顺序（与页面 `MOD_ORDER` 一致，热键串才可比对 / 去重）。
const HOTKEY_MODS: [&str; 3] = ["Ctrl", "Shift", "Alt"];

/// 主键的规范写法（`numpad1` → `Numpad1`、`keya` → `A`、`space` → `Space`）。
///
/// 页面侧 `mainKeyOf` 直接用 `ev.code` 拼出这种形状；宿主侧收到手写 / AI 生成的
/// 热键时也得折成同一形状，否则「Ctrl+numpad1」和「Ctrl+Numpad1」会被当成两条。
fn canonical_main_key(main: &str) -> Option<String> {
    let raw = main.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    // 单字母 / 数字直接大写（`a` → `A`）。
    if raw.chars().count() == 1 {
        // `count() == 1` 之后必有一个字符；用 `if let` 而不是 `.unwrap()`，
        // 免得「计数与取首字符」两处口径将来改歪时变成一次 panic。
        if let Some(ch) = raw.chars().next() {
            return ch
                .is_ascii_alphanumeric()
                .then(|| ch.to_ascii_uppercase().to_string());
        }
    }
    if let Some(rest) = lower.strip_prefix("key") {
        if rest.chars().count() == 1 {
            // `keya` → `A`（字母行）与 `key1` → `1`（VTS 导出里的数字行）。
            if let Some(ch) = rest.chars().next() {
                if ch.is_ascii_alphabetic() || ch.is_ascii_digit() {
                    return Some(ch.to_ascii_uppercase().to_string());
                }
            }
        }
    }
    if let Some(rest) = lower.strip_prefix("digit") {
        if rest.chars().count() == 1 && rest.chars().all(|c| c.is_ascii_digit()) {
            return Some(rest.to_string());
        }
    }
    if let Some(rest) = lower.strip_prefix("numpad") {
        if rest.chars().count() == 1 && rest.chars().all(|c| c.is_ascii_digit()) {
            return Some(format!("Numpad{rest}"));
        }
    }
    // F1..F24（`f5` → `F5`）。
    if let Some(rest) = lower.strip_prefix('f') {
        if (1..=24).contains(&rest.parse::<u32>().unwrap_or(0)) && !rest.is_empty() {
            return Some(format!("F{rest}"));
        }
    }
    const NAMED: [&str; 25] = [
        "space", "enter", "tab", "backspace", "delete", "insert", "home", "end", "pageup",
        "pagedown", "up", "down", "left", "right", "minus", "equal", "bracketleft",
        "bracketright", "semicolon", "quote", "comma", "period", "slash", "backslash", "backquote",
    ];
    const DISPLAY: [&str; 25] = [
        "Space", "Enter", "Tab", "Backspace", "Delete", "Insert", "Home", "End", "PageUp",
        "PageDown", "Up", "Down", "Left", "Right", "Minus", "Equal", "BracketLeft",
        "BracketRight", "Semicolon", "Quote", "Comma", "Period", "Slash", "Backslash", "Backquote",
    ];
    NAMED
        .iter()
        .position(|name| *name == lower)
        .map(|index| DISPLAY[index].to_string())
}

/// 把「修饰键集合 + 主键」折成 v1 的规范化按键串（`Ctrl+Shift+Numpad1`）。
///
/// 页面里有一份等价实现（`keysFromEvent`）：录制在页面侧完成，宿主侧在写入前
/// 再做一次归一化 —— 两边必须输出同一形状，否则「录了却对不上」。
pub fn hotkey_normalize(mods: &[&str], main: &str) -> Option<String> {
    if HOTKEY_MODS.iter().any(|m| m.eq_ignore_ascii_case(main.trim())) {
        return None;
    }
    let main = canonical_main_key(main)?;
    let mut picked: Vec<&str> = Vec::new();
    for name in HOTKEY_MODS {
        if mods.iter().any(|m| m.eq_ignore_ascii_case(name)) {
            picked.push(name);
        }
    }
    let mut parts = picked;
    parts.push(&main);
    Some(parts.join("+"))
}

/// 把「规范化热键串」折成 Win32 `RegisterHotKey` 要的 `(modifiers, vk)`（CMD-055）。
///
/// 主键用 `VK_*` 常量；字母 / 数字直接用 ASCII 码（Win32 的虚拟键码与 ASCII 大写
/// 一致）。认不出来的主键（例如 `Numpad1`）返回 `None` —— 调用方就跳过注册，
/// 热键页里那条仍然可见、可编辑，只是按下去没反应（比悄悄删掉它更诚实）。
///
/// 修饰键口径：`MOD_ALT=1`、`MOD_CONTROL=2`、`MOD_SHIFT=4`、`MOD_WIN=8`，
/// 另加 `MOD_NOREPEAT=0x4000` 抑制长按连发（按住不放只触发一次）。
pub fn parse_hotkey_combo(keys: &str) -> Option<(u32, u32)> {
    let text = keys.trim();
    if text.is_empty() {
        return None;
    }
    let mut mods = 0u32;
    let mut main = "";
    for part in text.split('+') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= 0x0002,
            "shift" => mods |= 0x0004,
            "alt" => mods |= 0x0001,
            "win" | "meta" | "super" => mods |= 0x0008,
            _ => main = part,
        }
    }
    if main.is_empty() {
        return None;
    }
    let vk = virtual_key_code(main)?;
    Some((mods | 0x4000, vk))
}

/// 单个主键名 → 虚拟键码。只认能 1:1 映射到 `VK_*` 的写法。
fn virtual_key_code(main: &str) -> Option<u32> {
    let canonical = canonical_main_key(main)?;
    if canonical.chars().count() == 1 {
        let ch = canonical.chars().next()?;
        if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
            return Some(ch as u32);
        }
    }
    // F1..F24：VK_F1 = 0x70 起连续排。
    if let Some(rest) = canonical.strip_prefix('F') {
        if let Ok(index) = rest.parse::<u32>() {
            if (1..=24).contains(&index) {
                return Some(0x70 + index - 1);
            }
        }
    }
    // Numpad1..Numpad9 / Numpad0：VK_NUMPAD0 = 0x60 起连续排。
    if let Some(rest) = canonical.strip_prefix("Numpad") {
        if let Ok(digit) = rest.parse::<u32>() {
            if digit <= 9 {
                return Some(0x60 + digit);
            }
        }
    }
    let code = match canonical.as_str() {
        "Space" => 0x20,
        "Enter" => 0x0D,
        "Tab" => 0x09,
        "Backspace" => 0x08,
        "Delete" => 0x2E,
        "Insert" => 0x2D,
        "Home" => 0x24,
        "End" => 0x23,
        "PageUp" => 0x21,
        "PageDown" => 0x22,
        "Up" => 0x26,
        "Down" => 0x28,
        "Left" => 0x25,
        "Right" => 0x27,
        // OEM 键：VK_OEM_1..VK_OEM_7 按 US 布局排列。
        "Minus" => 0xBD,
        "Equal" => 0xBB,
        "BracketLeft" => 0xDB,
        "BracketRight" => 0xDD,
        "Backslash" => 0xDC,
        "Semicolon" => 0xBA,
        "Quote" => 0xDE,
        "Comma" => 0xBC,
        "Period" => 0xBE,
        "Slash" => 0xBF,
        "Backquote" => 0xC0,
        _ => return None,
    };
    Some(code)
}

/// 归一化一张热键表（每条只补 `enabled` / 校验 `keys`，`action` 原样保留 ——
/// AI 或用户手改过的动作细节不能被界面抹掉）。
pub fn normalize_hotkeys(value: Option<&Value>) -> Vec<Value> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(object) = item.as_object() else {
            continue;
        };
        let keys = object
            .get("keys")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        // CMD-055 Item 4：**不再丢弃 keys 为空的热键**。VTS 导入 / 用户新建 / 还没
        // 录制的热键都可能是空键位，之前整条被删掉，热键页看起来「导入了 0 条」。
        // 空键位的条目照样落盘、照样出现在列表里，只是 `RegisterHotKey` 会跳过它。
        if keys.is_empty() {
            let mut entry: Map<String, Value> = object.clone();
            entry.insert("keys".into(), Value::String(String::new()));
            entry
                .entry("enabled".to_string())
                .or_insert(Value::Bool(false));
            entry
                .entry("name".to_string())
                .or_insert_with(|| Value::String(String::new()));
            if !entry.contains_key("id") {
                entry.insert("id".into(), Value::String(format!("hk-{}", out.len() + 1)));
            }
            let raw = entry
                .get("actionType")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    entry
                        .get("action")
                        .and_then(Value::as_object)
                        .and_then(|o| o.get("type"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_default();
            let action_type = if HOTKEY_ACTIONS.contains(&raw.as_str()) {
                raw
            } else {
                "motion".to_string()
            };
            entry.insert("actionType".into(), Value::String(action_type));
            out.push(Value::Object(entry));
            continue;
        }
        // 归一化：`shift+ctrl+numpad1` 与 `Ctrl+Shift+Numpad1` 是同一条热键，
        // 落盘前统一成后者（否则去重、显示、比对三处都得各写一遍大小写逻辑）。
        let mut parts: Vec<&str> = keys.split('+').map(str::trim).collect();
        let main = parts.pop().unwrap_or("");
        let Some(keys) = hotkey_normalize(&parts, main) else {
            continue;
        };
        let mut entry = object.clone();
        entry.insert("keys".into(), Value::String(keys));
        // 缺 `enabled` 一律算**关**（用户 2026-12-01：导入进来的热键不能自己就是开的，
        // 得用户一条条自己打开）。旧口径补 `true`，于是 VTS 导入后 31 条全亮着。
        entry
            .entry("enabled".to_string())
            .or_insert(Value::Bool(false));
        // 动作类型收敛到 [`HOTKEY_ACTIONS`]：未知值一律落回 `motion`（页面下拉不会出现
        // 空白项）。**只动 `actionType` 这个扁平字段** —— `action` 本体是带参数的对象
        //（`{"type":"motion","index":2}`），界面不能抹掉它。
        let raw = entry
            .get("actionType")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                entry
                    .get("action")
                    .and_then(Value::as_object)
                    .and_then(|o| o.get("type"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .or_else(|| {
                entry
                    .get("type")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        let action_type = if HOTKEY_ACTIONS.contains(&raw.as_str()) {
            raw
        } else {
            "motion".to_string()
        };
        entry.insert("actionType".into(), Value::String(action_type));
        entry
            .entry("name")
            .or_insert_with(|| Value::String(String::new()));
        if !entry.contains_key("id") {
            entry.insert("id".into(), Value::String(format!("hk-{}", out.len() + 1)));
        }
        out.push(Value::Object(entry));
    }
    out
}

fn one() -> f64 {
    1.0
}
fn yes() -> bool {
    true
}
fn default_win_w() -> f64 {
    PET_WIN_W_DEFAULT
}
fn default_win_h() -> f64 {
    PET_WIN_H_DEFAULT
}

impl Default for PetConfig {
    fn default() -> Self {
        Self {
            image: String::new(),
            model: String::new(),
            scale: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
            rotation: 0.0,
            click_through: false,
            topmost: true,
            visible: true,
            pos_x: None,
            pos_y: None,
            win_w: PET_WIN_W_DEFAULT,
            win_h: PET_WIN_H_DEFAULT,
            extra: Map::new(),
        }
    }
}

impl PetConfig {
    /// 把任意来源（旧配置 / 控制台传入的 JSON）收敛成合法值。
    /// **纯函数**，可单测；口径与 v1 `loadConfig` 一致（越界 / 非法静默回落）。
    pub fn normalize(mut self) -> Self {
        if !self.scale.is_finite() || !(PET_SCALE_MIN..=PET_SCALE_MAX).contains(&self.scale) {
            self.scale = 1.0;
        }
        // Item 10：落盘 / 广播的缩放永远是两位小数（滚轮连乘不会攒出浮点尾巴）。
        self.scale = round_scale(self.scale).clamp(PET_SCALE_MIN, PET_SCALE_MAX);
        if !self.rotation.is_finite() {
            self.rotation = 0.0;
        } else {
            self.rotation = self.rotation.clamp(-180.0, 180.0);
        }
        if !self.offset_x.is_finite() {
            self.offset_x = 0.0;
        }
        if !self.offset_y.is_finite() {
            self.offset_y = 0.0;
        }
        if !self.win_w.is_finite() {
            self.win_w = PET_WIN_W_DEFAULT;
        }
        self.win_w = self.win_w.clamp(PET_WIN_W_MIN, PET_WIN_W_MAX);
        if !self.win_h.is_finite() {
            self.win_h = PET_WIN_H_DEFAULT;
        }
        self.win_h = self.win_h.clamp(PET_WIN_H_MIN, PET_WIN_H_MAX);
        // v1 的口径：`model` 优先；两者都空 = 没有形象（窗口显示空状态提示）。
        self.image = self.image.trim().to_string();
        self.model = self.model.trim().to_string();
        self
    }

    pub fn is_live2d(&self) -> bool {
        !self.model.is_empty()
    }
}

/// 解析一段配置 JSON（坏 JSON 回落默认值，不让桌宠开不出来）。
pub fn parse_config(text: &str) -> PetConfig {
    serde_json::from_str::<PetConfig>(text)
        .map(PetConfig::normalize)
        .unwrap_or_default()
}

/// 配置落点：`<exe 根>\state\apps\pet\lunac.pet.v1.json`（CMD-091 持久状态桶）。
pub fn config_path(root: &std::path::Path) -> std::path::PathBuf {
    crate::paths::plugin_data_of(root, "pet").join(CONFIG_FILE)
}

/// 设了 `model` 时以模型目录的单文件 `lunac.pet.json` 为准：它在打开模型时
/// 自动迁移并回填变换 / 热键 / 动作 / 参数快照，重开桌宠不会丢。
pub fn load_config(root: &std::path::Path) -> PetConfig {
    let path = config_path(root);
    let mut cfg = match std::fs::read_to_string(&path) {
        Ok(text) => parse_config(&text),
        Err(_) => PetConfig::default(),
    };
    overlay_model_pet(&mut cfg);
    cfg
}

/// 把 `<模型目录>/lunac.pet.json` 的 `transform` / `params` / `hotkeys` 叠回配置。
fn overlay_model_pet(cfg: &mut PetConfig) {
    if cfg.model.trim().is_empty() {
        return;
    }
    let Ok(dir) = pet_model_dir(&cfg.model) else {
        return;
    };
    let pet = read_model_pet(&dir);
    if let Some(transform) = pet.get("transform").and_then(Value::as_object) {
        let number = |key: &str| transform.get(key).and_then(Value::as_f64);
        if let Some(scale) = number("scale") {
            cfg.scale = round_scale(scale);
        }
        if let Some(rotation) = number("rotation") {
            cfg.rotation = rotation;
        }
        if let Some(offset_x) = number("offsetX") {
            cfg.offset_x = offset_x;
        }
        if let Some(offset_y) = number("offsetY") {
            cfg.offset_y = offset_y;
        }
        if let Some(win_w) = number("winW") {
            cfg.win_w = win_w;
        }
        if let Some(win_h) = number("winH") {
            cfg.win_h = win_h;
        }
        if let Some(win_x) = number("winX") {
            cfg.pos_x = Some(win_x.round() as i32);
        }
        if let Some(win_y) = number("winY") {
            cfg.pos_y = Some(win_y.round() as i32);
        }
    }
    if let Some(params) = pet.get("pinnedParams").and_then(Value::as_array) {
        if !params.is_empty() {
            cfg.extra.insert(
                "pinnedParams".to_string(),
                Value::Array(params.clone()),
            );
        }
    }
    if let Some(hotkeys) = pet.get("hotkeys").and_then(Value::as_array) {
        if !hotkeys.is_empty() {
            cfg.extra
                .insert("hotkeys".to_string(), Value::Array(hotkeys.clone()));
        }
    }
    if let Some(active) = pet.get("activeState").and_then(Value::as_object) {
        let params_entry = cfg
            .extra
            .entry("params".to_string())
            .or_insert_with(|| json!({}));
        if let Some(map) = params_entry.as_object_mut() {
            let entry = map.entry(cfg.model.clone()).or_insert_with(|| json!({}));
            if let Some(numbers) = entry.as_object_mut() {
                for (id, value) in active {
                    if let Some(number) = value.as_f64() {
                        numbers.insert(id.clone(), json!(number));
                    }
                }
            }
        }
    }
}

/// 保存配置并把变换 / 窗口矩形同步进 `<模型目录>/lunac.pet.json` 的 `transform`。
pub fn save_config(root: &std::path::Path, cfg: &PetConfig) -> Result<(), String> {
    let path = config_path(root);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建配置目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(cfg).map_err(|e| format!("序列化配置失败：{e}"))?;
    std::fs::write(&path, text).map_err(|e| format!("写配置失败：{e}"))?;
    if !cfg.model.trim().is_empty() {
        if let Ok(dir) = pet_model_dir(&cfg.model) {
            let transform = json!({
                "scale": round_scale(cfg.scale),
                "rotation": cfg.rotation,
                "offsetX": cfg.offset_x,
                "offsetY": cfg.offset_y,
                "winX": cfg.pos_x,
                "winY": cfg.pos_y,
                "winW": cfg.win_w,
                "winH": cfg.win_h,
            });
            let _ = write_model_pet(&dir, &json!({ "transform": transform }));
        }
    }
    Ok(())
}

// ══════════════════════════════════════════════════════════════════
//  「主动反应」配置（v1 `ProactiveCfg`，2026-10-09 / 2026-10-17 口径）
// ══════════════════════════════════════════════════════════════════
//
// 字段名与 v1 **逐字一致**；计数字段（`date` / `used`）与配置共用同一个对象
// （v1 同款：不引入第二个存储）。读「今日已用」时 `date != 今天` ⇒ 视为 0
// （跨日自动归零，不必写盘）。
//
// 这一层只做「配置的读写 + 归一化」；调度 / 抓屏 / 发问在桌宠侧，后续接。
// 归一化必须是纯函数：坏值回落默认、越界夹到区间（v1 `clampInt` 同口径）。

/// (min, max, fallback)：与 v1 `PROACTIVE_*` 常量逐条对应。
const PROACTIVE_INTERVAL: (u32, u32, u32) = (1, 1440, 30);
const PROACTIVE_CAP: (u32, u32, u32) = (0, 200, 20);
const PROACTIVE_POLL: (u32, u32, u32) = (5, 600, 20);
const PROACTIVE_GAP: (u32, u32, u32) = (30, 3600, 600);
const PROACTIVE_DIFF: (u32, u32, u32) = (1, 64, 12);

fn clamp_int(value: Option<&Value>, (min, max, fallback): (u32, u32, u32)) -> u32 {
    match value.and_then(Value::as_f64) {
        Some(raw) if raw.is_finite() => {
            let rounded = raw.round() as i64;
            rounded.clamp(min as i64, max as i64) as u32
        }
        _ => fallback,
    }
}

/// 把「当前盘上的 proactive」与「本次 patch」合成一份合法配置。
///
/// * 缺字段 ⇒ 沿用当前；当前也没有 ⇒ 用默认；
/// * 旧键（`autoShot` / `autoShotMin` / `screenWatch` / `screenWatchSec`）做一次性迁移：
///   三个开关按 OR 合并，轮询秒数用 `screenWatchSec` 回填（v1 同口径，迁移后旧键消失）；
/// * `patch` 显式给了 `used` 才改计数（`0` 表示清零），否则保留当前值。
pub fn normalize_proactive(current: Option<&Value>, patch: Option<&Value>) -> Value {
    let cur = current.and_then(Value::as_object);
    let patch_map = patch.and_then(Value::as_object);
    let pick = |key: &str| -> Option<&Value> {
        patch_map
            .and_then(|map| map.get(key))
            .or_else(|| cur.and_then(|map| map.get(key)))
    };
    let patch_flag = |key: &str| {
        patch_map
            .and_then(|map| map.get(key))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let enabled = pick("enabled").and_then(Value::as_bool).unwrap_or(false)
        || patch_flag("autoShot")
        || patch_flag("screenWatch");
    let interval_min = clamp_int(pick("intervalMin"), PROACTIVE_INTERVAL);
    let daily_cap = clamp_int(pick("dailyCap"), PROACTIVE_CAP);
    let screen_poll_sec = clamp_int(
        pick("screenPollSec").or_else(|| pick("screenWatchSec")),
        PROACTIVE_POLL,
    );
    let screen_min_gap_sec = clamp_int(pick("screenMinGapSec"), PROACTIVE_GAP);
    let screen_diff = clamp_int(pick("screenDiff"), PROACTIVE_DIFF);
    let date = pick("date")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    // `used`：patch 显式给了就按它（0 = 清零）；否则保留当前（坏值按 0）。
    let used_source = patch_map
        .and_then(|map| map.get("used"))
        .or_else(|| cur.and_then(|map| map.get("used")));
    let used = used_source
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(|value| value.floor() as u64)
        .unwrap_or(0);
    json!({
        "enabled": enabled,
        "intervalMin": interval_min,
        "dailyCap": daily_cap,
        "screenPollSec": screen_poll_sec,
        "screenMinGapSec": screen_min_gap_sec,
        "screenDiff": screen_diff,
        "date": date,
        "used": used,
    })
}

/// 合并保存「主动反应」配置，返回保存后的完整配置 JSON。
pub fn set_proactive_json(patch: &str) -> String {
    let root = exe_root();
    let mut cfg = load_config(&root);
    let incoming: Value = match serde_json::from_str(patch) {
        Ok(value) => value,
        Err(e) => return json!({ "error": format!("配置不是合法 JSON：{e}") }).to_string(),
    };
    if !incoming.is_object() {
        return json!({ "error": "配置必须是 JSON 对象" }).to_string();
    }
    let current = cfg.extra.get("proactive").cloned();
    let normalized = normalize_proactive(current.as_ref(), Some(&incoming));
    cfg.extra.insert("proactive".to_string(), normalized);
    if let Err(e) = save_config(&root, &cfg) {
        return json!({ "error": e }).to_string();
    }
    notify_window(WM_PET_APPLY, 0);
    serde_json::to_string(&cfg).unwrap_or_else(|_| "{}".to_string())
}

// ══════════════════════════════════════════════════════════════════
//  桌宠旁挂文件 / 动作文件（v1 `commands.rs` 的对应物）
// ══════════════════════════════════════════════════════════════════
//
// 用户口径（2026-10-10）：**热键、表情、动作都跟模型文件夹走** —— 换模型 / 换机器
// 拷走整个文件夹就完整。布局与 v1 一致：
//   · `<模型目录>\lunac-live2d\lunac.hotkeys.json` / `lunac.chains.json`；
//   · lunac 新建的动作在 `<模型目录>\lunac-live2d\motions\`；
//   · 用户 / 作者自带的 `*.motion3.json` 原地不动（改名 / 删除按名先查新目录再查模型根）。
// 旧位置（模型目录根）由 `resolve_pet_side_file` 做一次性迁移（移动，失败则退回旧位置）。
//
// 口子收最小：side 文件只认固定文件名；动作文件只认**纯文件名 + `.motion3.json`**。

const PET_SIDE_DIR: &str = "lunac-live2d";
const PET_MOTIONS_SUBDIR: &str = "motions";

/// 模型文件（`*.model3.json`）所在目录。
fn pet_model_dir(model_path: &str) -> Result<std::path::PathBuf, String> {
    let path = std::path::Path::new(model_path);
    if !path.is_file() {
        return Err("模型文件不存在".to_string());
    }
    path.parent()
        .map(|dir| dir.to_path_buf())
        .ok_or_else(|| "模型路径没有父目录".to_string())
}

// ══════════════════════════════════════════════════════════════════
//  控制台的数据面：热键 / 动作链 / 人格 / 记忆（Item 6 / 7 / 12）
// ══════════════════════════════════════════════════════════════════

/// `pet_model_dir` 的公开包装（`lib.rs` 的 FFI 层要按模型路径拿目录）。
pub fn pet_model_dir_from_path(
    model_path: &str,
) -> Result<std::path::PathBuf, String> {
    pet_model_dir(model_path)
}

/// 热键表文件名（与 `pet_side_file_path` 的 `lunac-live2d/` 目录一起定位）。
pub const SIDECAR_HOTKEYS: &str = "lunac.hotkeys.json";
/// 动作链文件名。
pub const SIDECAR_CHAINS: &str = "lunac.chains.json";
/// 调试参数旁挂文件名（CMD-035：v1 `lunac.params.json`，逐字同名）。
pub const SIDECAR_PARAMS: &str = "lunac.params.json";
/// UI 侧旁挂文件名（`idleMotions` / 动作页的「循环常驻」等纯前端偏好）。
pub const SIDECAR_UI: &str = "lunac.ui.json";
/// 调试参数别名表（CMD-061 Item 3）：`{ ParamId: { alias, description } }`。
pub const SIDECAR_PARAM_ALIASES: &str = "lunac.param-aliases.json";
/// 每个动作自己的参数链（CMD-061 Item 4），keyed by 动作名。
pub const SIDECAR_MOTION_CHAINS: &str = "lunac.motion-chains.json";

/// 「恢复 lunac_*」要重建的默认动作集（名字 + 该动作驱动的参数）。
///
/// 名字带 `lunac_` 前缀是刻意的：`motions-reset` 只碰这批，作者自带的动作一个不动。
/// 参数用 Cubism 标准 id，任何模型都有（缺失的会被引擎忽略，不会报错）。
pub const DEFAULT_LUNAC_MOTIONS: [(&str, &[&str]); 3] = [
    (
        "lunac_idle.motion3.json",
        &["ParamAngleX", "ParamAngleY", "ParamAngleZ"],
    ),
    (
        "lunac_wave.motion3.json",
        &["ParamAngleZ", "ParamArmLA"],
    ),
    (
        "lunac_nod.motion3.json",
        &["ParamAngleY", "ParamEyeLOpen", "ParamEyeROpen"],
    ),
];
/// 人格文本上限（超了截断，页面同步显示这个数）。
pub const PERSONA_MAX_CHARS: usize = 8000;

/// 热键动作类型（v1 `pet-hotkeys.ts` 的 8 种，逐字同键）。
///
/// 页面按这张表画「动作类型」下拉；`HOTKEY_ACTIONS` 也是 `normalize_hotkeys` 的合法值域。
pub const HOTKEY_ACTIONS: [&str; 8] = [
    "motion", "expression", "param", "chain", "toggleThrough", "console", "chat", "quit",
];

/// 读旁挂文件里某个键的数组（缺文件 / 坏 JSON / 不是数组 ⇒ 空）。
///
/// `dir` 是**模型目录**，文件在 `lunac-live2d/<name>`（旧位置也认，见 `resolve_pet_side_file`）。
fn read_side_array(dir: &std::path::Path, name: &str, key: &str) -> Vec<Value> {
    let new_path = dir.join(PET_SIDE_DIR).join(name);
    let old_path = dir.join(name);
    let path = if new_path.is_file() {
        new_path
    } else if old_path.is_file() {
        old_path
    } else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(value) => value
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// `lunac.params.json` 里的参数置顶表（CMD-035 / v1 同文件同名）。
///
/// 结构：`{ "params": [{ "id": "...", "value": 0.0 }] }`。坏值逐条丢弃，
/// 缺文件 ⇒ 空（调试页的「置顶」列表与显示窗的 `pagePins` 共用这一份）。
pub fn read_params(dir: &std::path::Path) -> Vec<Value> {
    let pet = read_model_pet(dir);
    if let Some(items) = pet.get("pinnedParams").and_then(Value::as_array) {
        let mut out: Vec<Value> = Vec::new();
        for item in items {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let id = id.trim();
            if id.is_empty() {
                continue;
            }
            let value = item.get("value").and_then(Value::as_f64).unwrap_or(0.0);
            out.push(json!({ "id": id, "value": value }));
        }
        // 单文件里已经有 `pinnedParams` 这一键 ⇒ 它就是权威（哪怕被清成 `[]`，
        // 也不许回落旧 sidecar 把数据复活回来）。
        return out;
    }
    read_side_array(dir, SIDECAR_PARAMS, "params")
        .into_iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(Value::as_str)?.trim().to_string();
            if id.is_empty() {
                return None;
            }
            let value = item.get("value").and_then(Value::as_f64).unwrap_or(0.0);
            Some(json!({ "id": id, "value": value }))
        })
        .collect()
}

/// 写 `lunac.params.json`（合并式：整表替换，页面传什么就存什么）。
pub fn write_params(dir: &std::path::Path, params: &[Value]) -> Result<(), String> {
    let clean: Vec<Value> = params
        .iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(Value::as_str)?.trim().to_string();
            if id.is_empty() {
                return None;
            }
            Some(json!({
                "id": id,
                "value": item.get("value").and_then(Value::as_f64).unwrap_or(0.0),
            }))
        })
        .collect();
    write_sidecar(
        dir,
        SIDECAR_PARAMS,
        &json!({ "params": clean, "updatedAt": now_millis() }).to_string(),
    )?;
    // 单文件 `lunac.pet.json` 同步 `pinnedParams`。
    write_model_pet(dir, &json!({ "pinnedParams": clean }))?;
    Ok(())
}

/// 读调试参数别名表（CMD-061 Item 3）。
///
/// 形状：`{ "aliases": { "<ParamId>": { "alias": "左眼睁开", "description": "…" } },
/// "updatedAt": <ms> }`。缺文件 / 坏 JSON / 形状不对 ⇒ 空对象（页面按「没有别名」渲染）。
///
/// 修复 4：统一读单文件 `lunac.pet.json` 的 `params` 段（`migrate_model_pet` 会把旧
/// `lunac-live2d/lunac.param-aliases.json` 并进来）；**这一键不存在**才回落旧 sidecar。
pub fn read_param_aliases(model_dir: &std::path::Path) -> Value {
    let pet = read_model_pet(model_dir);
    if let Some(entry) = pet.get("params").filter(|value| value.is_object()) {
        return json!({
            "aliases": entry
                .get("aliases")
                .filter(|value| value.is_object())
                .cloned()
                .unwrap_or_else(|| json!({})),
            "updatedAt": entry.get("updatedAt").and_then(Value::as_u64).unwrap_or(0),
        });
    }
    let path = model_dir.join(PET_SIDE_DIR).join(SIDECAR_PARAM_ALIASES);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return json!({ "aliases": {}, "updatedAt": 0 });
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return json!({ "aliases": {}, "updatedAt": 0 });
    };
    let aliases = value
        .get("aliases")
        .filter(|entry| entry.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    json!({
        "aliases": aliases,
        "updatedAt": value.get("updatedAt").and_then(Value::as_u64).unwrap_or(0),
    })
}

/// 写别名表。空别名 + 空说明的条目直接丢掉（用户「清空」等于删除这一条）。
pub fn write_param_aliases(model_dir: &std::path::Path, aliases: &Value) -> Result<(), String> {
    let mut clean: Map<String, Value> = Map::new();
    if let Some(map) = aliases.get("aliases").and_then(Value::as_object).or_else(|| aliases.as_object()) {
        for (id, entry) in map {
            let id = id.trim();
            if id.is_empty() {
                continue;
            }
            let alias = entry
                .get("alias")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let description = entry
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if alias.is_empty() && description.is_empty() {
                continue;
            }
            clean.insert(
                id.to_string(),
                json!({ "alias": alias, "description": description }),
            );
        }
    }
    let payload = json!({ "aliases": clean, "updatedAt": now_millis() });
    write_sidecar(model_dir, SIDECAR_PARAM_ALIASES, &payload.to_string())?;
    // 单文件 `lunac.pet.json` 的 `params` 段同步（权威读源，见 `read_param_aliases`）。
    write_model_pet(model_dir, &json!({ "params": payload }))?;
    Ok(())
}

/// 旧版动作参数链旁挂文件（`lunac-live2d/lunac.motion-chains.json`）的原始读数。
///
/// **只给迁移用**（`migrate_model_pet`）：它不能反过来调 `read_motion_chains`，
/// 否则「读 ⇒ 迁移 ⇒ 读」无限递归。
fn legacy_sidecar_motion_chains(model_dir: &std::path::Path) -> Value {
    let path = model_dir.join(PET_SIDE_DIR).join(SIDECAR_MOTION_CHAINS);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return json!({ "motions": {}, "updatedAt": 0 });
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return json!({ "motions": {}, "updatedAt": 0 });
    };
    let motions = value
        .get("motions")
        .filter(|entry| entry.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    json!({
        "motions": motions,
        "updatedAt": value.get("updatedAt").and_then(Value::as_u64).unwrap_or(0),
    })
}

/// 读每个动作的参数链（CMD-061 Item 4）。
///
/// 形状：`{ "motions": { "<动作名>": { "loop": bool, "steps": [ … ] } }, "updatedAt": ms }`。
/// 统一读单文件 `lunac.pet.json` 的 `motionChains` 段（先自动迁移）；缺键 / 坏 JSON ⇒ 空对象。
pub fn read_motion_chains(model_dir: &std::path::Path) -> Value {
    let pet = migrate_model_pet(model_dir);
    let Some(entry) = pet.get("motionChains").filter(|value| value.is_object()) else {
        return json!({ "motions": {}, "updatedAt": 0 });
    };
    json!({
        "motions": entry
            .get("motions")
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| json!({})),
        "updatedAt": entry.get("updatedAt").and_then(Value::as_u64).unwrap_or(0),
    })
}

/// 写每个动作的参数链（整表替换，页面 / AI 传什么就存什么）。
///
/// 同步落盘 **`lunac.pet.json` 的 `motionChains` 段**（权威读源）；旧 sidecar 留一份兼容。
pub fn write_motion_chains(model_dir: &std::path::Path, data: &Value) -> Result<(), String> {
    let motions = data
        .get("motions")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let payload = json!({ "motions": motions, "updatedAt": now_millis() });
    write_sidecar(model_dir, SIDECAR_MOTION_CHAINS, &payload.to_string())?;
    write_model_pet(model_dir, &json!({ "motionChains": payload }))
}

/// 写整张动作链表（AI / 桥的另一半；`read_chains` 是它的读侧）。
///
/// 同步落盘 **`lunac.pet.json` 的 `chains` 段**（权威读源）；旧 sidecar 留一份兼容。
pub fn write_chains(model_dir: &std::path::Path, chains: &[Value]) -> Result<(), String> {
    write_sidecar(
        model_dir,
        SIDECAR_CHAINS,
        &json!({ "chains": chains, "updatedAt": now_millis() }).to_string(),
    )?;
    write_model_pet(model_dir, &json!({ "chains": chains }))
}

/// 热键表落盘：**单文件 `lunac.pet.json` 的 `hotkeys` 段是权威读源**，旧
/// `lunac-live2d/lunac.hotkeys.json` 同步留一份（兼容老版本 / 外部工具）。
///
/// 所有写热键的入口都必须走这里 —— 以前只写 sidecar，`lunac.pet.json` 里那份
/// 永远停在迁移时的旧快照，重开模型就「热键全丢了」。
fn persist_hotkeys(dir: &std::path::Path, list: &[Value]) -> Result<(), String> {
    write_sidecar(
        dir,
        SIDECAR_HOTKEYS,
        &json!({ "hotkeys": list, "updatedAt": now_millis() }).to_string(),
    )?;
    write_model_pet(dir, &json!({ "hotkeys": list }))
}

/// 递归找 `*.vtube.json`（深度 ≤ 5、条目 ≤ 200），按路径排序。
///
/// CMD-060 Item 1：模型包里的 VTS 热键表经常埋在 `Export/` 这类子目录，
/// 只扫一层会「导入完 0 条热键」，用户以为功能坏了。
pub fn find_vtube_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    const MAX_DEPTH: usize = 5;
    const MAX_FILES: usize = 200;
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    let mut queue: std::collections::VecDeque<(std::path::PathBuf, usize)> =
        std::collections::VecDeque::new();
    queue.push_back((dir.to_path_buf(), 0));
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
            if name.to_ascii_lowercase().ends_with(".vtube.json") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// 找一份可用的 `.vtube.json`（模型目录 → `<exe 根>` → 用户主目录，均递归）。
fn find_vtube_file() -> Option<std::path::PathBuf> {
    let root = exe_root();
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(cfg) = pet_model_dir(&load_config(&root).model) {
        dirs.push(cfg);
    }
    dirs.push(root.clone());
    if let Ok(home) = std::env::var("USERPROFILE") {
        if !home.trim().is_empty() {
            dirs.push(std::path::PathBuf::from(home));
        }
    }
    for dir in dirs {
        if let Some(hit) = find_vtube_files(&dir).into_iter().next() {
            return Some(hit);
        }
    }
    None
}

/// VTS 的键名 → 本桌宠的规范主键名（`LeftControl`+`Key1` → `Ctrl`+`1`）。
///
/// VTS 导出的是 KeyboardEvent 的 `code` 名；这里只翻译顶层拿到的那几种写法，
/// 认不出来的原样交给 `canonical_main_key` 再试一次。
fn vts_key_part(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    let mapped = match lower.as_str() {
        "leftcontrol" | "rightcontrol" | "control" | "ctrl" => "Ctrl",
        "leftshift" | "rightshift" | "shift" => "Shift",
        "leftalt" | "rightalt" | "alt" => "Alt",
        "leftmeta" | "rightmeta" | "meta" | "win" | "os" => "Win",
        _ => return None,
    };
    Some(mapped)
}

/// 从 VTube Studio 的 `.vtube.json` 热键表导入（CMD-035 Item 3 / CMD-055 Item 4）。
///
/// VTS 导出的结构是 `{ "hotkeys": [{ "name": "...", "action": "...", "file": "...",
/// "hotkey": "leftcontrol+key1" }] }`；
/// 这里**保留全部能映射的动作类热键**，并且尽量保留它原来的键位组合：
///   · 动作（`TriggerAnimation` / `motion`）⇒ 动作类热键；
///   · 表情（`TriggerExpression` / `expression`）⇒ 表情类热键（VTS 的表情也要能用）；
///   · 其余类型（插件触发 / 开网页）⇒ 丢弃，本桌宠没有对应动作；
///   · 键位为空的热键也保留（`enabled: false`），用户在热键页自己录一个就行。
///
/// 返回 `(热键条目, 错误)`；文件读不到 / 坏 JSON 时条目为空、错误非空。
fn read_vtube_hotkeys(path: &str) -> (Vec<Value>, String) {
    let path = path.trim();
    // 页面没有文件选择器（控制台是纯页面），所以空路径 = **自动找**：模型目录、
    // `<exe 根>`、用户主目录下的 `*.vtube.json`（VTS 导出的默认落点就在这几处）。
    let resolved = if path.is_empty() {
        find_vtube_file()
    } else {
        Some(std::path::PathBuf::from(path))
    };
    let Some(resolved) = resolved else {
        return (
            Vec::new(),
            "没找到 .vtube.json：先用 VTube Studio 导出热键表，或把它放到模型目录".to_string(),
        );
    };
    let Ok(text) = std::fs::read_to_string(&resolved) else {
        return (Vec::new(), "读不到这个文件".to_string());
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return (Vec::new(), "不是合法 JSON".to_string());
    };
    let list = value
        .get("hotkeys")
        .or_else(|| value.get("Hotkeys"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if list.is_empty() {
        return (Vec::new(), "文件里没有热键条目".to_string());
    }
    let mut out: Vec<Value> = Vec::new();
    for item in list {
        // CMD-060 Item 1：VTS 自己的导出是 PascalCase（`Name` / `Action` / `File`），
        // 旧的 camelCase 导出也要继续认。
        let name = json_str_any(&item, &["name", "Name"]);
        if name.is_empty() {
            continue;
        }
        let action = json_str_any(&item, &["action", "Action"]);
        let action_lower = action.to_ascii_lowercase();
        let is_motion = action_lower.contains("triggeranimation")
            || action_lower.contains("motion");
        let is_expr = action_lower.contains("triggerexpression")
            || action_lower.contains("expression");
        if !is_motion && !is_expr {
            // 插件触发 / 开网页这类本桌宠没有对应动作，导入只会留一排点了没反应的条目。
            continue;
        }
        // 键位组合：VTS 存的是 `leftcontrol+key1` 这种 code 串，翻译成 `Ctrl+1`。
        let combo = read_vtube_combo(&item);
        if is_expr {
            let expr = json_str_any(&item, &["file", "File"]);
            let expr = if expr.is_empty() {
                name.clone()
            } else {
                expr.rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(&expr)
                    .trim_end_matches(".exp3.json")
                    .to_string()
            };
            out.push(json!({
                "id": format!("vtube-{}", out.len() + 1),
                "keys": combo,
                "actionType": "expression",
                "action": { "type": "expression", "name": expr },
                "name": expr,
                "enabled": vts_hotkey_active(&item),
                "label": name,
            }));
            continue;
        }
        // 动作名：优先 `file`（VTS 记的是模型里的相对路径），否则用热键名。
        let file = json_str_any(&item, &["file", "File"]);
        let motion = if file.is_empty() { name.clone() } else { file };
        let motion = motion
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&motion)
            .trim_end_matches(".motion3.json")
            .to_string();
        out.push(json!({
            "id": format!("vtube-{}", out.len() + 1),
            "keys": combo,
            "actionType": "motion",
            "action": { "type": "motion", "name": motion },
            "name": motion,
            "enabled": vts_hotkey_active(&item),
            "label": name,
        }));
    }
    if out.is_empty() {
        (out, "没有可映射的动作 / 表情类热键".to_string())
    } else {
        (out, String::new())
    }
}

/// VTS 条目在 VTS 里是不是站着的（`IsActive` / `isActive`）。
///
/// **导入一律关闭**（用户 2026-12-01）：导入是一次批量搬运，不是用户逐条授权 ——
/// 缺省 `true` 的老口径让 31 条热键一进来 24 条全亮着，用户还得一条条去关。
/// VTS 里显式写着 `IsActive: true` 的也不点亮：开关只由用户在热键页自己打开。
#[allow(dead_code)]
fn vts_hotkey_active(_item: &Value) -> bool {
    false
}

/// 依次取第一个存在的字符串字段（大小写两种写法都认）。
fn json_str_any(item: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| item.get(*key).and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_string()
}

/// VTS 键位条目的取值：`Triggers` 既可能是 `{Trigger1,Trigger2,Trigger3}`，
/// 也可能是 `[{Key, Value}, ...]` / `["LeftControl", ...]`（两种导出都在野外见过）。
fn vts_trigger_parts(item: &Value) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let Some(triggers) = item.get("Triggers").or_else(|| item.get("triggers")) else {
        return parts;
    };
    match triggers {
        Value::Object(map) => {
            for key in ["Trigger1", "Trigger2", "Trigger3", "trigger1", "trigger2", "trigger3"] {
                if let Some(text) = map.get(key).and_then(Value::as_str) {
                    let text = text.trim();
                    if !text.is_empty() {
                        parts.push(text.to_string());
                    }
                }
            }
        }
        Value::Array(list) => {
            for entry in list {
                let text = match entry {
                    Value::String(text) => text.trim().to_string(),
                    Value::Object(map) => json_str_any(
                        &Value::Object(map.clone()),
                        &["Key", "key", "Code", "code", "Value", "value"],
                    ),
                    _ => String::new(),
                };
                if !text.is_empty() {
                    parts.push(text);
                }
            }
        }
        _ => {}
    }
    parts
}

/// VTS 条目里的键位 → 规范化热键串（`leftcontrol+key1` → `Ctrl+1`）。
///
/// CMD-060 Item 1：除了 `hotkey` / `keys` / `key`（大小写两种写法），还认
/// `Triggers.{Trigger1,Trigger2,Trigger3}` —— VTS 自己的导出给的是后者。
///
/// 认不出 / 没绑定的条目返回空串：条目**留在列表里**（可编辑），只是不参与
/// `RegisterHotKey`。旧实现遇到这种条目整条删掉，于是「导入了 100% 却一条都不剩」。
fn read_vtube_combo(item: &Value) -> String {
    let mut raw = json_str_any(item, &["hotkey", "Hotkey", "keys", "Keys", "key", "Key"]);
    if raw.is_empty() {
        raw = vts_trigger_parts(item).join("+");
    }
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    let mut mods: Vec<&str> = Vec::new();
    let mut main = "";
    for part in raw.split('+') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match vts_key_part(part) {
            Some(known) => {
                if !mods.contains(&known) {
                    mods.push(known);
                }
            }
            None => main = part,
        }
    }
    if main.is_empty() {
        return String::new();
    }
    hotkey_normalize(&mods, main).unwrap_or_default()
}

/// 动作文件的 `Meta` 段（新建动作模板 / 动作页的信息展示用）。
///
/// 读不到 / 坏 JSON / 没有 `Meta` ⇒ 空对象（页面据此显示「没有元信息」）。
pub fn motion_meta_json(model_path: &str, name: &str) -> String {
    let found = match find_motion_file(model_path, name) {
        Ok(path) => path,
        Err(e) => return json!({ "ok": false, "error": e }).to_string(),
    };
    let Some(path) = found else {
        return json!({ "ok": false, "error": "动作文件不存在" }).to_string();
    };
    let meta = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.get("Meta").cloned())
        .unwrap_or_else(|| json!({}));
    json!({
        "ok": true,
        "path": path.to_string_lossy().to_string(),
        "meta": meta,
    })
    .to_string()
}

/// 写一个旁挂 JSON 文件（目录不存在就建）。`dir` 是**模型目录**。
pub fn write_sidecar(dir: &std::path::Path, name: &str, json: &str) -> Result<(), String> {
    let target = dir.join(PET_SIDE_DIR).join(name);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("建目录失败：{e}"))?;
    }
    std::fs::write(&target, json).map_err(|e| format!("写 {name} 失败：{e}"))
}

/// 旧版动作链旁挂文件（`lunac-live2d/lunac.chains.json`）的原始读数。**只给迁移用**。
fn legacy_sidecar_chains(dir: &std::path::Path) -> Vec<Value> {
    let path = dir.join(PET_SIDE_DIR).join(SIDECAR_CHAINS);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    match value.get("chains").and_then(Value::as_array) {
        Some(items) => items.clone(),
        None => Vec::new(),
    }
}

/// 旧版热键旁挂文件（`lunac-live2d/lunac.hotkeys.json`）的原始读数。**只给迁移用**。
fn legacy_sidecar_hotkeys(dir: &std::path::Path) -> Vec<Value> {
    let path = dir.join(PET_SIDE_DIR).join(SIDECAR_HOTKEYS);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    normalize_hotkeys(value.get("hotkeys"))
}

/// 读动作链表：统一从单文件 `lunac.pet.json` 的 `chains` 段取。
///
/// 先 [`migrate_model_pet`] —— 打开一个**已有**模型目录（没有重新走一遍导入流程）
/// 也会顺手把同目录 `*.vtube.json` 与旧 sidecar 合并进 `lunac.pet.json`。
/// 之后**只看 key 在不在**：用户把动作链清空成 `[]` 之后，旧文件里的数据绝不复活。
pub fn read_chains(dir: &std::path::Path) -> Vec<Value> {
    let pet = migrate_model_pet(dir);
    match pet.get("chains") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

/// 读热键表：统一从单文件 `lunac.pet.json` 的 `hotkeys` 段取（先自动迁移）。
///
/// 同样只看 key 在不在 —— 清空成 `[]` 就是「真的没有热键了」，不许把旧 sidecar 复活。
pub fn read_hotkeys(dir: &std::path::Path) -> Vec<Value> {
    let pet = migrate_model_pet(dir);
    match pet.get("hotkeys") {
        Some(items) if items.is_array() => normalize_hotkeys(Some(items)),
        _ => Vec::new(),
    }
}

/// 人格文本落盘位置：`<exe 根>/config/pet-persona.md`。
///
/// 与 v1、`memory.rs`、`core-agent`、`pet_panel.dart` 同一口径 —— 人格只有一份，
/// 谁读谁写都落这个文件。旧位置是 `<exe 根>/ModuleData/pet/pet-persona.md`
/// （见 [`persona_legacy_path`]），只在读不到新文件时回落一次。
pub fn persona_path() -> std::path::PathBuf {
    persona_path_in(&exe_root())
}

/// 旧位置（v2 早期版本写过这里的）：只作一次性回落读，**不再写入**。
pub fn persona_legacy_path() -> std::path::PathBuf {
    persona_legacy_path_in(&exe_root())
}

fn persona_path_in(root: &std::path::Path) -> std::path::PathBuf {
    crate::paths::config_write_path(root, "pet", "pet-persona.md")
}

fn persona_legacy_path_in(root: &std::path::Path) -> std::path::PathBuf {
    crate::paths::plugin_data_of(root, "pet").join("pet-persona.md")
}

fn write_persona_at(root: &std::path::Path, text: &str) -> Result<(), String> {
    let path = persona_path_in(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("建目录失败：{e}"))?;
    }
    let trimmed: String = text.chars().take(PERSONA_MAX_CHARS).collect();
    std::fs::write(&path, trimmed).map_err(|e| format!("写人格失败：{e}"))
}

/// 读人格：新位置优先；只有旧位置有 ⇒ 顺手搬到 `config/`（搬不动就退回旧文件读）。
fn read_persona() -> String {
    read_persona_at(&persona_path(), &persona_legacy_path())
}

fn read_persona_for(root: &std::path::Path) -> String {
    read_persona_at(&persona_path_in(root), &persona_legacy_path_in(root))
}

fn read_persona_at(path: &std::path::Path, legacy: &std::path::Path) -> String {
    if let Ok(text) = std::fs::read_to_string(path) {
        return text;
    }
    let Ok(text) = std::fs::read_to_string(legacy) else {
        return String::new();
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // 迁移失败不影响读取：人格内容照旧从旧文件来。
    let _ = std::fs::write(path, &text);
    text
}

/// 桌宠可用的人格预设 + 当前激活 id（统一从 `config/personas.json` 派生）。
///
/// 只暴露 `{ id, name, scope }`：控制台的下拉框只需要这三项，细节留在人格库里。
fn pet_persona_catalog_at(root: &std::path::Path) -> (String, Vec<Value>) {
    let raw = crate::chat_settings::personas_json(root);
    let value: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let active = value
        .get("activePetId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let presets = value
        .get("personas")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let scope = item.get("scope").and_then(Value::as_str)?;
                    if scope != "pet" && scope != "both" {
                        return None;
                    }
                    let id = item.get("id").and_then(Value::as_str)?;
                    if id.is_empty() {
                        return None;
                    }
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                        .unwrap_or(id);
                    Some(json!({ "id": id, "name": name, "scope": scope }))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    (active, presets)
}

/// 控制台人格包的统一形状：正文 + 当前桌宠预设 + 可选预设 + 上限。
fn persona_payload_at(root: &std::path::Path, saved: Option<bool>) -> Value {
    let (active_pet_id, presets) = pet_persona_catalog_at(root);
    let mut payload = json!({
        "type": "persona",
        "text": read_persona_for(root),
        "activePetId": active_pet_id,
        "presets": presets,
        "maxChars": PERSONA_MAX_CHARS,
    });
    if let Some(saved) = saved {
        payload["saved"] = Value::Bool(saved);
    }
    payload
}

/// 把桌宠人格正文写回**当前激活的桌宠预设**（只改 `prompt`，绝不碰 AI 专属预设）。
fn sync_active_pet_prompt_at(root: &std::path::Path, text: &str) -> Result<(), String> {
    let raw = crate::chat_settings::personas_json(root);
    let mut value: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let Some(active_id) = value
        .get("activePetId")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return Ok(());
    };
    if active_id.is_empty() {
        return Ok(());
    }
    let Some(personas) = value.get_mut("personas").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    let mut touched = false;
    for persona in personas.iter_mut() {
        if persona.get("id").and_then(Value::as_str) != Some(active_id.as_str()) {
            continue;
        }
        let scope = persona.get("scope").and_then(Value::as_str).unwrap_or("");
        if scope != "pet" && scope != "both" {
            continue;
        }
        let role = persona
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if let Value::Object(map) = persona {
            // 文本框展示的是「role + 空行 + prompt」的编译正文。能剥掉 role 就只改
            // `prompt`；用户整段替换（不再以 role 开头）时清空 role，避免下次激活
            // 时把旧角色设定又拼回去、造成重复。
            let prompt = if role.is_empty() {
                text.to_string()
            } else if let Some(rest) = text.trim_start().strip_prefix(&role) {
                rest.trim_start().to_string()
            } else {
                map.insert("role".into(), Value::String(String::new()));
                text.to_string()
            };
            map.insert("prompt".into(), Value::String(prompt));
            touched = true;
        }
        break;
    }
    if !touched {
        return Ok(());
    }
    crate::chat_settings::save_personas(
        root,
        &json!({
            "personas": personas.clone(),
            "activePetId": active_id,
        }),
    )
    .map(|_| ())
}

/// 保存桌宠人格：先同步 `personas.json` 的激活预设，再落 `pet-persona.md`。
///
/// 顺序不能反：`save_personas` 会按「role + prompt」重编译一次 `.md`，最后再写
/// 用户原文，才能保证 `pet-persona.md` 与控制台文本框逐字一致。
fn save_persona_text_at(root: &std::path::Path, text: &str) -> Result<(), String> {
    let trimmed: String = text.chars().take(PERSONA_MAX_CHARS).collect();
    if let Err(error) = sync_active_pet_prompt_at(root, &trimmed) {
        eprintln!("[lunac-pet] 同步桌宠人格预设失败：{error}");
    }
    write_persona_at(root, &trimmed)
}

/// 激活一条桌宠人格（`activate_persona` 内部会同步 `config/pet-persona.md`）。
fn activate_pet_persona_at(root: &std::path::Path, id: &str) -> Result<(), String> {
    crate::chat_settings::activate_persona(root, &json!({ "scope": "pet", "id": id }))
        .map(|_| ())
}

/// 记忆 / 人格的展示包（控制台「人格」页两个卡片吃这一份）。
fn memory_payload() -> Value {
    let root = exe_root();
    let entries: Value = serde_json::from_str(&crate::memory::pet_list_json(&root, "memory"))
        .unwrap_or(Value::Null);
    json!({
        "type": "memory",
        "entries": entries.get("entries").cloned().unwrap_or(entries),
        "persona": read_persona(),
    })
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 控制台初次握手时推的整包：配置 + 动作 + 动作链 + 热键 + 语音 + 人格 + 记忆。
///
/// 拆成多条消息（而不是一个大对象）是有意的：页面按 `type` 分派，
/// 少一条状态就少一块字段，互不牵连。
fn builtin_console_state() -> Value {
    let root = exe_root();
    let (active_pet_persona_id, persona_presets) = pet_persona_catalog_at(&root);
    let cfg = load_config(&root);
    let dir = pet_model_dir(&cfg.model).ok();
    let motions = dir
        .as_ref()
        .and_then(|d| list_motion_files(&d.to_string_lossy()).ok())
        .unwrap_or_default();
    let chains = dir.as_deref().map(read_chains).unwrap_or_default();
    // CMD-061：动作的参数链 + 调试参数别名（两者都是「模型目录 → 页面」的单向展示数据）。
    let motion_chains = dir
        .as_deref()
        .map(read_motion_chains)
        .unwrap_or_else(|| json!({ "motions": {}, "updatedAt": 0 }));
    let param_aliases = dir
        .as_deref()
        .map(read_param_aliases)
        .unwrap_or_else(|| json!({ "aliases": {}, "updatedAt": 0 }));
    let hotkeys = dir.as_deref().map(read_hotkeys).unwrap_or_default();
    let params = dir.as_deref().map(read_params).unwrap_or_default();
    // 主动反应（含今日配额）：v1 同口径按本机日期清零。
    let proactive = normalize_proactive(
        Some(&cfg.extra.get("proactive").cloned().unwrap_or(Value::Null)),
        None,
    );
    let hotkey_states = cfg
        .extra
        .get("hotkeyStates")
        .cloned()
        .unwrap_or_else(|| json!({}));
    json!({
        "type": "console-state",
        "config": config_with_extra_motions(&cfg),
        "motions": motions,
        "chains": chains,
        "motionChains": motion_chains,
        "paramAliases": param_aliases,
        "hotkeys": hotkeys,
        "params": params,
        "idleMotions": idle_motion_files(&cfg.model),
        // CMD-060 Item 1：独立的 `*.exp3.json` 也让控制台看得见（表情类热键的目标
        // 下拉走 `CONS.coreIds.expressions`，模型没登记的表情只能从这份补）。
        "extraExpressions": serde_json::from_str::<Value>(&exp3_files_json(&cfg.model))
            .ok()
            .and_then(|value| value.get("files").cloned())
            .unwrap_or_else(|| json!([])),
        "hotkeyStates": hotkey_states,
        "proactive": proactive,
        "voice": serde_json::from_str::<Value>(&crate::pet_voice::status_json(&root))
            .unwrap_or(Value::Null),
        "persona": read_persona_for(&root),
        "personaPresets": persona_presets,
        "activePetPersonaId": active_pet_persona_id,
        "memory": serde_json::from_str::<Value>(&crate::memory::pet_list_json(&root, "memory"))
            .unwrap_or(Value::Null),
    })
}

fn pet_side_file_path(model_path: &str, name: &str) -> Result<std::path::PathBuf, String> {
    Ok(pet_model_dir(model_path)?.join(PET_SIDE_DIR).join(name))
}

fn pet_side_legacy_path(model_path: &str, name: &str) -> Result<std::path::PathBuf, String> {
    Ok(pet_model_dir(model_path)?.join(name))
}

/// 读路径：新位置优先；只有旧位置有 ⇒ 顺手搬过去（搬不动就退回旧位置）。
fn resolve_pet_side_file(model_path: &str, name: &str) -> Result<std::path::PathBuf, String> {
    let new_path = pet_side_file_path(model_path, name)?;
    if new_path.is_file() {
        return Ok(new_path);
    }
    let old_path = pet_side_legacy_path(model_path, name)?;
    if old_path.is_file() {
        if let Some(parent) = new_path.parent() {
            if std::fs::create_dir_all(parent).is_ok() && std::fs::rename(&old_path, &new_path).is_ok()
            {
                return Ok(new_path);
            }
        }
        return Ok(old_path);
    }
    Ok(new_path)
}

/// 写路径：恒为新位置，并保证父目录存在（旧位置若还留着同一份，尽力先搬过去）。
fn prepare_pet_side_write(model_path: &str, name: &str) -> Result<std::path::PathBuf, String> {
    let new_path = pet_side_file_path(model_path, name)?;
    if let Some(parent) = new_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建 lunac-live2d 目录失败：{e}"))?;
    }
    if !new_path.is_file() {
        if let Ok(old_path) = pet_side_legacy_path(model_path, name) {
            if old_path.is_file() {
                let _ = std::fs::rename(&old_path, &new_path);
            }
        }
    }
    Ok(new_path)
}

fn read_side_file(model_path: &str, name: &str, what: &str) -> Result<Option<String>, String> {
    let path = resolve_pet_side_file(model_path, name)?;
    if !path.is_file() {
        return Ok(None);
    }
    std::fs::read_to_string(&path)
        .map(Some)
        .map_err(|e| format!("读{what}失败：{e}"))
}

fn write_side_file(
    model_path: &str,
    name: &str,
    json: &str,
    what: &str,
) -> Result<String, String> {
    let path = prepare_pet_side_write(model_path, name)?;
    std::fs::write(&path, json).map_err(|e| format!("写{what}失败：{e}"))?;
    Ok(path.to_string_lossy().to_string())
}

/// 动作文件目录：`<模型目录>/lunac-live2d/motions`。
fn motion_file_dir(model_path: &str) -> Result<std::path::PathBuf, String> {
    Ok(pet_model_dir(model_path)?
        .join(PET_SIDE_DIR)
        .join(PET_MOTIONS_SUBDIR))
}

/// 校验动作文件名：只允许纯文件名 + `.motion3.json` 后缀。
fn motion_file_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("文件名不能为空".to_string());
    }
    if trimmed.contains('\\') || trimmed.contains('/') || trimmed.contains("..") {
        return Err("文件名只能是不带路径的名字".to_string());
    }
    if !trimmed.to_ascii_lowercase().ends_with(".motion3.json") {
        return Err("文件必须叫 *.motion3.json".to_string());
    }
    Ok(trimmed.to_string())
}

/// 「新建动作」没给参数时的回落 id 清单（CMD-055 Item 4）。
///
/// 优先用显示窗缓存的模型元数据里的参数 id（挑角度 / 身体这类看得见动静的），
/// 元数据还没到就退到三个 Cubism 标准参数名 —— **绝不能返回空表**，空表会生成
/// 一个 0 条曲线的动作文件，挂上去等于什么都没发生。
fn fallback_motion_ids(model_path: &str) -> Vec<String> {
    const PREFERRED: [&str; 3] = ["ParamAngleX", "ParamAngleZ", "ParamBodyAngleX"];
    let mut out: Vec<String> = Vec::new();
    let meta = MODEL_META
        .lock()
        .ok()
        .and_then(|slot| slot.clone());
    if let Some(meta) = meta {
        if let Some(list) = meta.get("parameters").and_then(Value::as_array) {
            for item in list {
                let Some(id) = item.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let id = id.trim();
                // 物理输出 / 明显是内部量的参数铺曲线没意义，跳过。
                if id.is_empty() || id.starts_with("ParamPhysics") {
                    continue;
                }
                if !out.iter().any(|existing| existing == id) {
                    out.push(id.to_string());
                }
            }
        }
    }
    if out.is_empty() {
        let physics = physics_output_ids(model_path);
        for id in PREFERRED {
            if !physics.iter().any(|item| item == id) {
                out.push(id.to_string());
            }
        }
    }
    out
}

/// 按名查现有动作文件：先新目录，再模型根（用户 / 作者自带）。
fn find_motion_file(model_path: &str, name: &str) -> Result<Option<std::path::PathBuf>, String> {
    let pure = motion_file_name(name)?;
    let dir = pet_model_dir(model_path)?;
    let new_path = dir.join(PET_SIDE_DIR).join(PET_MOTIONS_SUBDIR).join(&pure);
    if new_path.is_file() {
        return Ok(Some(new_path));
    }
    let old_path = dir.join(&pure);
    if old_path.is_file() {
        return Ok(Some(old_path));
    }
    Ok(None)
}

/// 一个动作文件（`{ 路径, 展示名 }`，与 v1 `MotionFile` 同形）。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MotionFileRef {
    pub path: String,
    pub name: String,
}

/// **递归**列出模型目录下所有 `*.motion3.json`（深度 ≤ 5、条目 ≤ 3000），按路径排序。
/// 顺序 = 注入引擎的组内序号（前端编号必须与它一致）。
pub fn list_motion_files(dir: &str) -> Result<Vec<MotionFileRef>, String> {
    const MAX_DEPTH: usize = 5;
    const MAX_FILES: usize = 3000;
    let root = std::path::PathBuf::from(dir);
    if !root.is_dir() {
        return Err("不是一个文件夹".to_string());
    }
    let mut out: Vec<MotionFileRef> = Vec::new();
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
            if !name.to_ascii_lowercase().ends_with(".motion3.json") {
                continue;
            }
            out.push(MotionFileRef {
                path: path.to_string_lossy().to_string(),
                name: name.trim_end_matches(".motion3.json").to_string(),
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// 递归列出 `*.exp3.json`（热键「重新导入」的回落数据源；展示名优先取 `Name`）。
pub fn list_exp3_files(dir: &str) -> Result<Vec<MotionFileRef>, String> {
    const MAX_DEPTH: usize = 5;
    const MAX_FILES: usize = 3000;
    let root = std::path::PathBuf::from(dir);
    if !root.is_dir() {
        return Err("不是一个文件夹".to_string());
    }
    let mut out: Vec<MotionFileRef> = Vec::new();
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
            let Some(file_name) = path.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            if !file_name.to_ascii_lowercase().ends_with(".exp3.json") {
                continue;
            }
            let display = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .and_then(|value| {
                    value
                        .get("Name")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| file_name.trim_end_matches(".exp3.json").to_string());
            out.push(MotionFileRef {
                path: path.to_string_lossy().to_string(),
                name: display,
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// 扫描一个模型文件夹（**递归**，深度 ≤ 5）：
/// `model3` / `vtube` / `motion3` / `exp3` / `cdi3` 五类绝对路径。
///
/// CMD-060 Item 1：只扫一层时，把模型包放在 `模型名/` 子目录里的作者资源
/// （`motions/`、`expressions/`、`Export/`）全部看不见 —— 导入完「热键 0 条、动作 0 个」。
pub fn scan_model_folder(dir: &str) -> Result<Value, String> {
    const MAX_DEPTH: usize = 5;
    let root = std::path::PathBuf::from(dir);
    if !root.is_dir() {
        return Err("不是一个文件夹".to_string());
    }
    let mut model3: Vec<String> = Vec::new();
    let mut vtube: Vec<String> = Vec::new();
    let mut motion3: Vec<String> = Vec::new();
    let mut exp3: Vec<String> = Vec::new();
    let mut cdi3: Vec<String> = Vec::new();
    let mut queue: std::collections::VecDeque<(std::path::PathBuf, usize)> =
        std::collections::VecDeque::new();
    queue.push_back((root, 0));
    while let Some((current, depth)) = queue.pop_front() {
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
            let Some(name) = path
                .file_name()
                .and_then(|value| value.to_str())
                .map(str::to_ascii_lowercase)
            else {
                continue;
            };
            let text = path.to_string_lossy().to_string();
            if name.ends_with(".model3.json") {
                model3.push(text);
            } else if name.ends_with(".vtube.json") {
                vtube.push(text);
            } else if name.ends_with(".motion3.json") {
                motion3.push(text);
            } else if name.ends_with(".exp3.json") {
                exp3.push(text);
            } else if name.ends_with(".cdi3.json") {
                cdi3.push(text);
            }
        }
    }
    model3.sort();
    vtube.sort();
    motion3.sort();
    exp3.sort();
    cdi3.sort();
    Ok(json!({
        "model3": model3,
        "vtube": vtube,
        "motion3": motion3,
        "exp3": exp3,
        "cdi3": cdi3,
    }))
}

// ── JSON 口子（给 FFI 用：失败也是一段 JSON，不让 Dart 侧抛异常）──────────

fn ok_error<T: Serialize>(result: Result<T, String>, key: &str) -> String {
    match result {
        Ok(value) => json!({ "ok": true, key: value }).to_string(),
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

/// side 文件白名单：`hotkeys` / `chains`（面板只允许这两个名字）。
fn side_name(kind: &str) -> Option<&'static str> {
    match kind {
        "hotkeys" => Some("lunac.hotkeys.json"),
        "chains" => Some("lunac.chains.json"),
        _ => None,
    }
}

/// 模型目录单文件配置：`<模型目录>/lunac.pet.json`（每个模型目录 1 个）。
///
/// 收口同一模型的热键、动作链、参数快照、参数置顶、别名、常驻动作、变换/窗口尺寸：
/// 换模型 = 拷走整个文件夹，重开桌宠 / 控制台 100% 复位回上次状态。
pub const MODEL_PET_FILE: &str = "lunac.pet.json";

/// 读 `<模型目录>/lunac.pet.json`（不存在 / 坏 JSON ⇒ 默认空壳 `schemaVersion: 1`）。
pub fn read_model_pet(model_dir: &std::path::Path) -> Value {
    let path = model_dir.join(MODEL_PET_FILE);
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({ "schemaVersion": 1 }))
}

/// 合并式写 `<模型目录>/lunac.pet.json`：已有键保留，patch 覆盖顶层段。
///
/// 坏值一律以合法结构兜底：`schemaVersion` 恒为 `1`。
pub fn write_model_pet(model_dir: &std::path::Path, patch: &Value) -> Result<(), String> {
    let mut current = read_model_pet(model_dir);
    let map = current
        .as_object_mut()
        .ok_or_else(|| "lunac.pet.json 不是对象".to_string())?;
    if let Some(incoming) = patch.as_object() {
        for (key, value) in incoming {
            if value.is_null() {
                continue;
            }
            map.insert(key.clone(), value.clone());
        }
    }
    map.insert("schemaVersion".to_string(), json!(1));
    std::fs::create_dir_all(model_dir).map_err(|e| format!("创建模型目录失败：{e}"))?;
    let text = serde_json::to_string_pretty(&current).map_err(|e| format!("序列化失败：{e}"))?;
    std::fs::write(model_dir.join(MODEL_PET_FILE), text)
        .map_err(|e| format!("写 lunac.pet.json 失败：{e}"))
}

/// 若 `lunac.pet.json` 缺某个段，自动合并同目录旧文件（`*.vtube.json` /
/// 旧版 `lunac-live2d/lunac.hotkeys.json` / `lunac.chains.json` / `lunac.params.json`）。
///
/// 返回迁移后的 JSON；已是完整单文件则原样返回（幂等，不重复覆盖用户的修改）。
pub fn migrate_model_pet(model_dir: &std::path::Path) -> Value {
    let path = model_dir.join(MODEL_PET_FILE);
    let existing = if path.is_file() {
        read_model_pet(model_dir)
    } else {
        json!({ "schemaVersion": 1 })
    };
    let mut merged = existing.clone();
    let Some(map) = merged.as_object_mut() else {
        return json!({ "schemaVersion": 1 });
    };
    // 每段的「有没有」一律用 `contains_key`：用户把某段清空成 `[]` / `{}` 也是
    // 「已经有这一键」，绝不能因为「空的」就把旧 sidecar 的数据复活回来。
    // 热键：先读旧版 `lunac-live2d/lunac.hotkeys.json`，没有再扫 `*.vtube.json`。
    if !map.contains_key("hotkeys") {
        let legacy_hotkeys = legacy_sidecar_hotkeys(model_dir);
        if !legacy_hotkeys.is_empty() {
            map.insert("hotkeys".to_string(), Value::Array(legacy_hotkeys));
        } else {
            let mut vtube_hotkeys: Vec<Value> = Vec::new();
            for vtube in find_vtube_files(model_dir) {
                let (items, _) = read_vtube_hotkeys(&vtube.to_string_lossy());
                for mut item in items {
                    if let Value::Object(entry) = &mut item {
                        entry.insert(
                            "id".to_string(),
                            json!(format!("vtube-{}", vtube_hotkeys.len() + 1)),
                        );
                    }
                    vtube_hotkeys.push(item);
                }
            }
            let normalized = normalize_hotkeys(Some(&Value::Array(vtube_hotkeys)));
            if !normalized.is_empty() {
                map.insert("hotkeys".to_string(), Value::Array(normalized));
            }
        }
    }
    if !map.contains_key("chains") {
        let chains = legacy_sidecar_chains(model_dir);
        if !chains.is_empty() {
            map.insert("chains".to_string(), Value::Array(chains));
        }
    }
    if !map.contains_key("motionChains") {
        let motion_chains = legacy_sidecar_motion_chains(model_dir);
        if motion_chains
            .get("motions")
            .and_then(Value::as_object)
            .is_some_and(|motions| !motions.is_empty())
        {
            map.insert("motionChains".to_string(), motion_chains);
        }
    }
    if !map.contains_key("idleMotions") {
        // 「循环常驻」清单（旧 `lunac-live2d/lunac.ui.json` 的 `idleMotions`）也并进单文件：
        // 用户口径是「换模型 = 拷走整个文件夹」，那份旧 sidecar 不该再是热键之外的漏网之鱼。
        let idle = read_side_array(model_dir, SIDECAR_UI, "idleMotions");
        if !idle.is_empty() {
            map.insert("idleMotions".to_string(), Value::Array(idle));
        }
    }
    if !map.contains_key("pinnedParams") {
        let pins = read_params(model_dir);
        if !pins.is_empty() {
            map.insert("pinnedParams".to_string(), Value::Array(pins));
        }
    }
    if !map.contains_key("params") {
        let aliases = read_param_aliases(model_dir);
        if aliases.as_object().is_some_and(|obj| !obj.is_empty()) {
            map.insert("params".to_string(), aliases);
        }
    }
    map.insert("schemaVersion".to_string(), json!(1));
    let _ = write_model_pet(model_dir, &merged);
    merged
}

/// 由模型文件路径拿目录并读取单文件配置（不存在时自动迁移）。
pub fn model_pet_for_path(model_path: &str) -> Value {
    let Ok(dir) = pet_model_dir(model_path) else {
        return json!({ "schemaVersion": 1 });
    };
    migrate_model_pet(&dir)
}

pub fn read_side_json(model_path: &str, kind: &str) -> String {
    let Some(name) = side_name(kind) else {
        return json!({ "ok": false, "error": "未知的旁挂文件类型" }).to_string();
    };
    // 单文件 `lunac.pet.json` 已经是热键表 / 动作链的**权威读源**：旧侧车
    // `lunac-live2d/lunac.hotkeys.json` 可能停在迁移时的空表 `{"hotkeys":[]}`，
    // 直读它 = 控制台热键整表丢失（实机 31 条就是这么丢的）。任何调用方都得走这里。
    if let Ok(dir) = pet_model_dir(model_path) {
        let value = match kind {
            "hotkeys" => json!({ "hotkeys": read_hotkeys(&dir) }),
            _ => json!({ "chains": read_chains(&dir) }),
        };
        return json!({ "ok": true, "text": value.to_string() }).to_string();
    }
    match read_side_file(model_path, name, "旁挂文件") {
        Ok(text) => json!({ "ok": true, "text": text }).to_string(),
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

pub fn write_side_json(model_path: &str, kind: &str, json_text: &str) -> String {
    let Some(name) = side_name(kind) else {
        return json!({ "ok": false, "error": "未知的旁挂文件类型" }).to_string();
    };
    // 用户 2026-12-01：热键表的 `enabled` 只有 [`set_hotkey_enabled`] 一个写入者。
    // 面板（Dart）是整表回写的，拿着旧快照写盘就会把别条刚打开的开关抹掉 ——
    // 所以这里写盘前先按盘上那条归一化一遍，新条目一律按「关」落盘。
    let payload = if kind == "hotkeys" {
        hotkey_payload_for_write(model_path, json_text)
    } else {
        json_text.to_string()
    };
    let result = write_side_file(model_path, name, &payload, "旁挂文件");
    if result.is_ok() {
        // 单文件 `lunac.pet.json` 同步：重开桌宠 / 控制台只读这一份。
        if let Ok(dir) = pet_model_dir(model_path) {
            let key = if kind == "hotkeys" { "hotkeys" } else { "chains" };
            let value: Value = serde_json::from_str(&payload)
                .ok()
                .and_then(|v: Value| v.get(key).cloned())
                .unwrap_or(Value::Null);
            if !value.is_null() {
                let mut patch = Map::new();
                patch.insert(key.to_string(), value);
                let _ = write_model_pet(&dir, &Value::Object(patch));
            }
        }
    }
    if kind == "hotkeys" && result.is_ok() {
        // 面板（Dart）改完热键表也要重注册：`RegisterHotKey` 绑在显示窗线程的消息队列上，
        // 只能在那个线程里注册 —— 这里只投消息。
        notify_window(WM_PET_RELOAD_HOTKEYS, 0);
    }
    ok_error(result, "path")
}

pub fn motion_files_json(model_path: &str) -> String {
    match pet_model_dir(model_path) {
        Ok(dir) => ok_error(list_motion_files(&dir.to_string_lossy()), "files"),
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

pub fn motion_write_json(model_path: &str, name: &str, contents: &str) -> String {
    let result = (|| -> Result<String, String> {
        let pure = motion_file_name(name)?;
        let dir = motion_file_dir(model_path)?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建动作目录失败：{e}"))?;
        let path = dir.join(&pure);
        if path.exists() {
            return Err(format!("{pure} 已存在"));
        }
        std::fs::write(&path, contents).map_err(|e| format!("写动作文件失败：{e}"))?;
        Ok(path.to_string_lossy().to_string())
    })();
    ok_error(result, "path")
}

/// 「新建动作」：按模板生成一个 `*.motion3.json`（CMD-035）。
///
/// 模板口径（v1「新建动作」同义）：`Meta.Duration` 取 `duration` 秒，每个参数铺一条
/// 两点的线性曲线（`0` 秒 → `value`，末尾 → `value`）。`include_physics=false` 时
/// **排除物理输出参数**（它们每帧被物理写值，铺曲线无效），条目数为 0 也照样能存。
///
/// 已存在同名文件 ⇒ 拒绝（不覆盖用户的动作）。
pub fn motion_create_json(
    model_path: &str,
    name: &str,
    ids: &[String],
    duration: f64,
    value: f64,
    include_physics: bool,
) -> String {
    let result = (|| -> Result<String, String> {
        let pure = motion_file_name(name)?;
        let dir = motion_file_dir(model_path)?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建动作目录失败：{e}"))?;
        let path = dir.join(&pure);
        if path.exists() {
            return Err(format!("{pure} 已存在"));
        }
        let duration = if duration.is_finite() && duration > 0.0 {
            duration.min(600.0)
        } else {
            2.0
        };
        let value = if value.is_finite() { value } else { 0.0 };
        let physics = physics_output_ids(model_path);
        // CMD-055 Item 4：`ids` 为空时不能生成「0 条曲线」的空动作（引擎挂上去等于
        // 什么都不动）。回落到模型元数据里的参数（优先角度类），再不行用三个固定 id。
        let ids: Vec<String> = if ids.iter().any(|id| !id.trim().is_empty()) {
            ids.iter().map(|id| id.to_string()).collect()
        } else {
            fallback_motion_ids(model_path)
        };
        let mut curves: Map<String, Value> = Map::new();
        let mut skipped = 0usize;
        for id in &ids {
            let id = id.trim();
            if id.is_empty() {
                continue;
            }
            if !include_physics && physics.iter().any(|item| item == id) {
                skipped += 1;
                continue;
            }
            curves.insert(
                id.to_string(),
                json!({
                    "Target": "Parameter",
                    "Id": id,
                    // Cubism 3/4 线性段：`[段类型, 起点值, 起点时间, 终点时间, 终点值]`，
                    // 段类型 `0.0` = Linear（`1.0` 是 Bezier，要 5 个控制点，写错整条曲线
                    // 被引擎丢弃 —— 动作「播了但模型不动」）。
                    "Segments": [0.0, value, 0.0, duration, value],
                }),
            );
        }
        let template = json!({
            "Version": 3,
            "Meta": {
                "Duration": duration,
                "Fps": 30.0,
                "Loop": false,
                "AreBeziersRestricted": true,
                "CurveCount": curves.len(),
                "TotalSegmentCount": curves.len() * 2,
                "TotalPointCount": curves.len() * 2,
                "UserDataCount": 0,
                "TotalUserDataSize": 0,
            },
            "Curves": Value::Array(curves.into_iter().map(|(_, v)| v).collect()),
        });
        std::fs::write(&path, template.to_string()).map_err(|e| format!("写动作文件失败：{e}"))?;
        Ok(json!({
            "path": path.to_string_lossy().to_string(),
            "curves": json!(ids.len().saturating_sub(skipped)),
            "skipped": skipped,
        })
        .to_string())
    })();
    result
        .map(|extra| {
            // `ok_error` 只认字符串，这里手工拼：多带曲线条数给页面显示。
            let parsed: Value = serde_json::from_str(&extra).unwrap_or_else(|_| json!({}));
            json!({
                "ok": true,
                "path": parsed.get("path").cloned().unwrap_or(Value::Null),
                "curves": parsed.get("curves").cloned().unwrap_or(json!(0)),
                "skipped": parsed.get("skipped").cloned().unwrap_or(json!(0)),
            })
            .to_string()
        })
        .unwrap_or_else(|e| json!({ "ok": false, "error": e }).to_string())
}

pub fn motion_delete_json(model_path: &str, name: &str) -> String {
    let result = (|| -> Result<(), String> {
        let path = find_motion_file(model_path, name)?.ok_or_else(|| "文件不存在".to_string())?;
        std::fs::remove_file(&path).map_err(|e| format!("删除动作文件失败：{e}"))
    })();
    ok_error(result, "deleted")
}

pub fn motion_rename_json(model_path: &str, from: &str, to: &str) -> String {
    let result = (|| -> Result<String, String> {
        let source = find_motion_file(model_path, from)?.ok_or_else(|| "原文件不存在".to_string())?;
        let pure = motion_file_name(to)?;
        let target = source
            .parent()
            .ok_or_else(|| "原文件没有父目录".to_string())?
            .join(&pure);
        if target.exists() {
            return Err(format!("{pure} 已存在"));
        }
        std::fs::rename(&source, &target).map_err(|e| format!("重命名动作文件失败：{e}"))?;
        Ok(target.to_string_lossy().to_string())
    })();
    ok_error(result, "path")
}

pub fn exp3_files_json(model_path: &str) -> String {
    match pet_model_dir(model_path) {
        Ok(dir) => ok_error(list_exp3_files(&dir.to_string_lossy()), "files"),
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

pub fn scan_folder_json(model_path: &str) -> String {
    let result = pet_model_dir(model_path)
        .and_then(|dir| scan_model_folder(&dir.to_string_lossy()));
    ok_error(result, "scan")
}

/// 形象偏移的落盘口径：有限值取整（像素），非法值归零。
///
/// 页面 Alt+拖动算出来的是浮点；直接存 12.000000001 会让配置文件看着像坏了。
fn round_offset(value: f64) -> f64 {
    if value.is_finite() {
        value.round()
    } else {
        0.0
    }
}

/// 给配置 JSON 附加 `extraMotions`（模型目录里的动作清单；模型为空 ⇒ 空数组）。
///
/// 这不是配置字段（不会落盘）：只是「每次套用配置时按当前模型目录重扫一遍」，
/// 让桌宠窗的引擎把 `*.motion3.json` 注入 `Lunac` 合成组，序号与「预设动作」页一致。
///
/// **字段名必须是 `file`**：`live2d-engine.js` 的注入处是
/// `(t.extraMotions ?? []).filter(m => m && m.file)`，缺 `file` 的条目会被整条丢掉
/// （`Lunac` 组就是空的）。`file` 给**绝对路径**，引擎自己过 `convertFileSrc`
/// （我们的实现是 `/fs/<hex>`），所以这里不能再预先编码成 URL。
pub fn config_with_extra_motions(cfg: &PetConfig) -> Value {
    let mut value = serde_json::to_value(cfg).unwrap_or(Value::Null);
    let extras = if cfg.model.trim().is_empty() {
        json!([])
    } else {
        match pet_model_dir(&cfg.model) {
            Ok(dir) => match list_motion_files(&dir.to_string_lossy()) {
                Ok(files) => Value::Array(
                    files
                        .iter()
                        .map(|file| {
                            json!({
                                // 引擎读的字段（唯一被 filter 的那个）。
                                "file": file.path,
                                // 控制台 / 页面展示用的别名，保持向后兼容。
                                "path": file.path,
                                "name": file.name,
                            })
                        })
                        .collect(),
                ),
                Err(_) => json!([]),
            },
            Err(_) => json!([]),
        }
    };
    if let Value::Object(map) = &mut value {
        map.insert("extraMotions".to_string(), extras.clone());
        // CMD-060 Item 1：模型目录里**独立**的 `*.exp3.json` 也要被发现。
        // `model3.json` 的 `FileReferences.Expressions` 只列作者登记过的表情；
        // 用户自己（或别处）丢进表情目录的文件原本在控制台里根本看不到。
        // 字段名 `extraExpressions`，结构同 `extraMotions`（`file` 是绝对路径）。
        let extra_exprs = if cfg.model.trim().is_empty() {
            json!([])
        } else {
            match pet_model_dir(&cfg.model) {
                Ok(dir) => match list_exp3_files(&dir.to_string_lossy()) {
                    Ok(files) => Value::Array(
                        files
                            .iter()
                            .map(|file| {
                                json!({
                                    "file": file.path,
                                    "path": file.path,
                                    "name": file.name,
                                })
                            })
                            .collect(),
                    ),
                    Err(_) => json!([]),
                },
                Err(_) => json!([]),
            }
        };
        map.insert("extraExpressions".to_string(), extra_exprs);
        // 「调试」页的实时参数滑条要按物理输出过滤（这些参数每帧被物理写值，
        // 滑条拖了也看不见效果）。页面不该再自己去读 physics3.json。
        map.insert(
            "physicsOutputs".to_string(),
            json!(physics_output_ids(&cfg.model)),
        );
        // 参数置顶表（`lunac.params.json`）：页面开局就套一遍，不用等用户点「置顶」。
        // CMD-055 Item 4：**不能塞进 `"params"`** —— `params` 是配置里的参数字典
        // （map），这里塞一个数组进去会把整张表覆盖成数组，页面读 `c.params` 时
        // 类型对不上、模型参数直接失效。用独立字段 `pinnedParams` 承载。
        let params = match pet_model_dir(&cfg.model) {
            Ok(dir) => Value::Array(read_params(&dir)),
            Err(_) => json!([]),
        };
        map.insert("pinnedParams".to_string(), params);
        // 每个动作的「循环常驻」开关。CMD-062 Item 3：发**完整文件路径**
        // （`{"file": path}`），否则引擎的 `idxOfMotionFile` 查不到、返回 -1，
        // 整条清单被丢掉（勾了「循环」什么都没发生）。
        map.insert(
            "idleMotions".to_string(),
            json!(idle_motion_files(&cfg.model)),
        );
        // CMD-061：显示窗也要能播「动作 / 动作链」，而它只吃这份 `apply.config`
        // （`console-state` 只发给控制台）。这几份数据本来就随配置一起读，塞在同一个
        // 包里最省一次往返 —— 缺了它们，控制台点播放时显示窗找不到对应的动作 / 链。
        map.insert("motionList".to_string(), extras);
        let (chains, motion_chains, param_aliases) = match pet_model_dir(&cfg.model) {
            Ok(dir) => (
                json!(read_chains(&dir)),
                read_motion_chains(&dir),
                read_param_aliases(&dir),
            ),
            Err(_) => (
                json!([]),
                json!({ "motions": {}, "updatedAt": 0 }),
                json!({ "aliases": {}, "updatedAt": 0 }),
            ),
        };
        map.insert("chains".to_string(), chains);
        map.insert("motionChains".to_string(), motion_chains);
        map.insert("paramAliases".to_string(), param_aliases);
        // 热键表也要给显示窗（用户 2026-12-03）。
        //
        // 以前只有控制台的 `console-state` 带 `hotkeys`，显示窗手里一直是空表 ⇒
        // 重开桌宠 / 重挂模型后，盘上 `enabled: true` 的那几条没有任何人去把效果
        // 重新套到模型上：开关（控制台读盘）显示着「开」，模型却是干净的一张脸。
        // 显示窗才是执行方（引擎在它那儿），所以表必须随 `apply` 一起下发。
        let hotkeys = match pet_model_dir(&cfg.model) {
            Ok(dir) => Value::Array(read_hotkeys(&dir)),
            Err(_) => json!([]),
        };
        map.insert("hotkeys".to_string(), hotkeys);
    }
    value
}

/// 读到并清洗过的「循环常驻动作」清单（动作名，已去重、跳过非法项）。
pub fn idle_motions(model_path: &str) -> Vec<String> {
    let text = model_path.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let Ok(dir) = pet_model_dir(text) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    // 权威读源是单文件 `lunac.pet.json` 的 `idleMotions`（`migrate_model_pet` 会把旧
    // `lunac-live2d/lunac.ui.json` 并进来）；这一键**不存在**才回落旧 sidecar。
    let pet = migrate_model_pet(&dir);
    let items = match pet.get("idleMotions").and_then(Value::as_array) {
        Some(items) => items.clone(),
        None => read_side_array(&dir, SIDECAR_UI, "idleMotions"),
    };
    for item in items {
        let Some(name) = item.as_str().map(str::trim).filter(|v| !v.is_empty()) else {
            continue;
        };
        if !out.iter().any(|existing| existing == name) {
            out.push(name.to_string());
        }
    }
    out
}

/// `idleMotions` 要发的形态：**完整文件路径**（`{"file": path}`）。
///
/// 引擎的 `setIdleMotions` 拿 `d.get(file)` 去 `extraMotions` 的下标表里查；
/// 那个表的键是 `file.path`（完整路径），而旁挂文件里存的是动作**名**。
/// 以前这里直接把名字发出去，`d.get(name)` 恒为 `-1`，于是「循环常驻」整条
/// 被 `filter(i.index >= 0)` 丢掉 —— 勾了没反应就是这个原因。
pub fn idle_motion_files(model_path: &str) -> Vec<Value> {
    let names = idle_motions(model_path);
    if names.is_empty() {
        return Vec::new();
    }
    let Ok(dir) = pet_model_dir(model_path) else {
        return Vec::new();
    };
    let Ok(files) = list_motion_files(&dir.to_string_lossy()) else {
        return Vec::new();
    };
    names
        .iter()
        .filter_map(|name| {
            files
                .iter()
                .find(|file| {
                    file.name == *name
                        || file
                            .path
                            .to_ascii_lowercase()
                            .ends_with(&format!("{}.motion3.json", name.to_ascii_lowercase()))
                })
                // `name` 一起发：页面 / 控制台两处都要能显示这一条叫什么。
                .map(|file| json!({ "file": file.path, "name": file.name, "path": file.path }))
        })
        .collect()
}

/// 单个动作的「循环常驻」开关（`idleMotions` 增删）。返回写盘后的完整清单。
pub fn set_idle_motion_json(model_path: &str, name: &str, on: bool) -> String {
    let dir = match pet_model_dir(model_path) {
        Ok(dir) => dir,
        Err(e) => return json!({ "ok": false, "error": e }).to_string(),
    };
    let name = name.trim();
    if name.is_empty() {
        return json!({ "ok": false, "error": "动作名为空" }).to_string();
    }
    let mut list = idle_motions(model_path);
    let exists = list.iter().any(|item| item == name);
    if on && !exists {
        list.push(name.to_string());
    } else if !on && exists {
        list.retain(|item| item != name);
    }
    let payload = json!({ "idleMotions": list, "updatedAt": now_millis() }).to_string();
    if let Err(e) = write_sidecar(&dir, SIDECAR_UI, &payload) {
        return json!({ "ok": false, "error": e }).to_string();
    }
    // 单文件 `lunac.pet.json` 同步（权威读源）：只写旧 sidecar 的话，下次读到的
    // 还是单文件里那份旧清单，「循环常驻」开关勾了等于没勾。
    if let Err(e) = write_model_pet(&dir, &json!({ "idleMotions": list })) {
        return json!({ "ok": false, "error": e }).to_string();
    }
    json!({ "ok": true, "idleMotions": list }).to_string()
}
/// 发给桌宠 WebView 的 `apply` 消息（配置 + 动作清单）。
pub fn config_payload(cfg: &PetConfig) -> String {
    json!({ "type": "apply", "config": config_with_extra_motions(cfg) }).to_string()
}

/// 动作清单变过（新建 / 恢复 / 改名 / 删除）时的 `apply` 消息：加一个 `reloadModel`
/// 标记，让显示窗把模型从盘上重挂一遍（CMD-055 Item 4）。
///
/// 不重挂的话 `mountLive2D` 只在挂载时把 `extraMotions` 注入 `'Lunac'` 组，
/// 用户新建的动作虽然写进了 `extraMotions`，引擎里那个组还是旧的 —— 点了没反应。
pub fn config_reload_payload(cfg: &PetConfig) -> Value {
    let mut config = config_with_extra_motions(cfg);
    if let Value::Object(map) = &mut config {
        map.insert("reloadModel".to_string(), Value::Bool(true));
    }
    json!({ "type": "apply", "config": config })
}

/// `model3.json` → `FileReferences.Physics` → `physics3.json` 的 `Output[].Destination.Id`。
///
/// 这就是**物理输出参数**：它们每帧被物理写值，动作模板里给它们铺曲线无效
/// （v1 `listPhysicsOutputs` 同口径；「新建动作」默认排除，opt-in 才包含）。
pub fn physics_output_ids(model_path: &str) -> Vec<String> {
    let Ok(dir) = pet_model_dir(model_path) else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(model_path) else {
        return Vec::new();
    };
    let Ok(definition) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let relative = definition
        .get("FileReferences")
        .and_then(|value| value.get("Physics"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if relative.is_empty() {
        return Vec::new();
    }
    let Ok(raw) = std::fs::read_to_string(dir.join(relative)) else {
        return Vec::new();
    };
    let Ok(physics) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    if let Some(settings) = physics.get("PhysicsSettings").and_then(Value::as_array) {
        for setting in settings {
            if let Some(outputs) = setting.get("Output").and_then(Value::as_array) {
                for output in outputs {
                    let Some(id) = output
                        .get("Destination")
                        .and_then(|value| value.get("Id"))
                        .and_then(Value::as_str)
                    else {
                        continue;
                    };
                    let id = id.trim();
                    if !id.is_empty() && !out.iter().any(|existing| existing == id) {
                        out.push(id.to_string());
                    }
                }
            }
        }
    }
    out
}

pub fn physics_outputs_json(model_path: &str) -> String {
    json!({ "ok": true, "ids": physics_output_ids(model_path) }).to_string()
}


// ══════════════════════════════════════════════════════════════════
//  模型定义（`*.model3.json`）校验
// ══════════════════════════════════════════════════════════════════

/// 导入前 / 控制台展示用的模型摘要（对齐 v1 `validateModelFile` 的返回信息）。
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub ok: bool,
    pub version: f64,
    pub textures: usize,
    pub motions: usize,
    pub expressions: usize,
    /// 模型声明的表情名（`FileReferences.Expressions[].Name`）—— 「模型调试」页直接列成按钮。
    pub expression_names: Vec<String>,
    /// 动作组名（`FileReferences.Motions` 的键）。
    pub motion_groups: Vec<String>,
    /// 失败原因 / 成功时的动作组摘要。
    pub reason: String,
}

/// 解析并校验 `*.model3.json`（Cubism 4：`Version >= 3` 且 `FileReferences.Moc` 非空）。
/// **纯逻辑**（除读文件外无副作用），可单测。
pub fn model_info_from_text(text: &str) -> ModelInfo {
    let parsed: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => {
            return ModelInfo {
                reason: "模型定义不是合法 JSON".to_string(),
                ..Default::default()
            }
        }
    };
    let version = parsed
        .get("Version")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let fr = parsed.get("FileReferences");
    let moc = fr
        .and_then(|f| f.get("Moc"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if moc.trim().is_empty() || version < 3.0 {
        return ModelInfo {
            version,
            reason: "这不是 Cubism 4 的模型定义（缺 FileReferences.Moc 或 Version < 3）—— 请选 *.model3.json"
                .to_string(),
            ..Default::default()
        };
    }
    let textures = fr
        .and_then(|f| f.get("Textures"))
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let expressions = fr
        .and_then(|f| f.get("Expressions"))
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let motions_map = fr.and_then(|f| f.get("Motions")).and_then(|v| v.as_object());
    let motions = motions_map.map(|m| m.len()).unwrap_or(0);
    let groups = motions_map
        .map(|m| m.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    // 表情名：引擎的 `model.expression(name)` 按 `Expressions[].Name` 查表（v1 同口径）。
    let expression_names = fr
        .and_then(|f| f.get("Expressions"))
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("Name").and_then(|n| n.as_str()))
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    ModelInfo {
        ok: true,
        version,
        textures,
        motions,
        expressions,
        expression_names,
        motion_groups: groups.clone(),
        reason: if groups.is_empty() {
            "无动作组".to_string()
        } else {
            groups.join(" / ")
        },
    }
}

pub fn read_model_info(path: &std::path::Path) -> ModelInfo {
    match std::fs::read_to_string(path) {
        Ok(text) => model_info_from_text(&text),
        Err(e) => ModelInfo {
            reason: format!("读不到模型文件：{e}"),
            ..Default::default()
        },
    }
}

// ══════════════════════════════════════════════════════════════════
//  资源路径（hex 编解码 + 放行范围）—— host 页与 Rust 侧同一套规则
// ══════════════════════════════════════════════════════════════════

/// UTF-8 字节 → 小写十六进制（host 页 JS 用同一算法）。
/// 生产侧只解码（[`decode_fs_path`]）；编码只用于单测验证两边一致。
#[cfg(test)]
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16)?;
        let lo = (bytes[i + 1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Some(out)
}

/// `/fs/<hex>` → 磁盘路径。`..` 一律拒（解码出来的是 URL 输入，不是用户手选的路径）。
pub fn decode_fs_path(hex: &str) -> Option<std::path::PathBuf> {
    let bytes = hex_decode(hex)?;
    let text = String::from_utf8(bytes).ok()?;
    if text.is_empty() {
        return None;
    }
    let path = std::path::PathBuf::from(text);
    // 越界路径在解码这一步就拒：后面 `path_allowed` 还会判，但没必要把
    // 「词法上形似目录内」的输入继续往下传。
    if has_parent_dir(&path) {
        return None;
    }
    Some(path)
}

fn lower(p: &std::path::Path) -> String {
    p.to_string_lossy().replace('/', "\\").to_lowercase()
}

/// 给 `.exp3.json` 的每个参数补上引擎分层表情要读的**小写**字段。
///
/// 不是 `.exp3.json`、或解析失败、或本来就没有 `Parameters` ⇒ 原样返回（一个字节都不改）。
/// 别名只在**缺**小写键时补，绝不覆盖已有的小写键（用户手写的文件优先）。
pub fn normalize_exp3_parameter_keys(file: &std::path::Path, bytes: Vec<u8>) -> Vec<u8> {
    let is_exp3 = file
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.to_ascii_lowercase().ends_with(".exp3.json"))
        .unwrap_or(false);
    if !is_exp3 {
        return bytes;
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return bytes;
    };
    let Ok(mut doc) = serde_json::from_str::<Value>(text) else {
        return bytes;
    };
    let Some(params) = doc.get_mut("Parameters").and_then(Value::as_array_mut) else {
        return bytes;
    };
    let mut changed = false;
    for param in params.iter_mut() {
        let Some(map) = param.as_object_mut() else {
            continue;
        };
        for (upper, lower) in [("Id", "id"), ("Value", "value"), ("Blend", "blend")] {
            if map.contains_key(lower) {
                continue;
            }
            if let Some(value) = map.get(upper).cloned() {
                map.insert(lower.to_string(), value);
                changed = true;
            }
        }
    }
    if !changed {
        return bytes;
    }
    serde_json::to_vec(&doc).unwrap_or(bytes)
}

/// 路径里有没有 `..`（没有 `canonicalize()` 也能判掉的那一类越界）。
pub fn has_parent_dir(path: &std::path::Path) -> bool {
    path.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
}

/// 真实路径；解析不了（不存在 / 无权限）返回 `None` —— 调用方只把它当双保险。
fn real_path(path: &std::path::Path) -> Option<std::path::PathBuf> {
    path.canonicalize().ok()
}

/// 只放行「当前形象」相关的文件：
///   · 图片模式：图片本体；
///   · Live2D 模式：模型目录下的任意文件（模型 JSON / 纹理 / 动作 / 表情）。
/// 其它路径一律拒绝（host 页在 WebView2 里，必须当成不可信输入）。
///
/// CMD-023（P0-1）两道闸：
///   1. 含 `..` 的路径直接拒 —— `C:\models\cat\..\..\..\config\ai.json`
///      在词法上还「看起来」在模型目录里，只有先拦掉 `..` 才谈得上比较；
///   2. 路径真实存在时再比一次 `canonicalize()` 后的真实路径（符号链接 / 8.3
///      短名可能把词法上的「目录内」指到目录外）。不存在的文件读也读不到，
///      所以此时以第 1 步 + 词法判据为准。
pub fn path_allowed(cfg: &PetConfig, path: &std::path::Path) -> bool {
    if has_parent_dir(path) {
        return false;
    }
    let target = lower(path);
    let in_shape_scope = if cfg.is_live2d() {
        let model = std::path::Path::new(&cfg.model);
        let Some(dir) = model.parent() else {
            return false;
        };
        // 必须落在模型目录内（父目录 + 分隔符），或正好是模型文件本身。
        target == lower(model) || target.starts_with(&(lower(dir) + "\\"))
    } else {
        !cfg.image.is_empty() && target == lower(std::path::Path::new(&cfg.image))
    };
    in_shape_scope && !escapes_real_scope(cfg, path)
}

/// 真实路径是否跑到形态目标之外（解析不了就当作「没跑出去」）。
fn escapes_real_scope(cfg: &PetConfig, path: &std::path::Path) -> bool {
    let Some(target) = real_path(path) else {
        return false;
    };
    if cfg.is_live2d() {
        let model = std::path::Path::new(&cfg.model);
        if real_path(model).as_deref() == Some(target.as_path()) {
            return false;
        }
        let Some(dir) = model.parent().and_then(real_path) else {
            return false;
        };
        !target.starts_with(&dir)
    } else {
        real_path(std::path::Path::new(&cfg.image)).as_deref() != Some(target.as_path())
    }
}

/// `/engine/<rest>` 解析失败的两类原因 —— **必须分开报**。
///
/// 两者用同一个 403 会把排障带偏：引擎文件没装好（最常见：用户只拷了 exe）
/// 在日志里看起来像「有人在做路径穿越」，而真正该看的是缺哪两个 js。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineAssetError {
    /// 越界：`..` / 绝对路径 / 盘符 / UNC / 编码残留。
    Traversal,
    /// 词法合法，但盘上没有这个文件（或引擎目录本身不存在）。
    Missing,
}

/// `/engine/<rest>` 的安全解析：只接受引擎目录内的普通相对路径。
///
/// URL 是不可信输入：`..`、绝对路径、盘符 / UNC 一律按越界处理；词法通过后
/// 再用 `canonicalize()` 比对真实前缀（`%2e%2e` 这类编码残留也一并拒掉 ——
/// 引擎资源名里没有合法的 `%`）。
pub fn safe_engine_asset(
    engine_dir: &std::path::Path,
    rest: &str,
) -> Result<std::path::PathBuf, EngineAssetError> {
    if rest.is_empty() || rest.starts_with('/') || rest.contains('%') {
        return Err(EngineAssetError::Traversal);
    }
    let relative = std::path::Path::new(rest);
    if relative
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(EngineAssetError::Traversal);
    }
    // 引擎目录自己不存在（没装引擎）是「缺文件」，不是越界。
    let Ok(real_dir) = engine_dir.canonicalize() else {
        return Err(EngineAssetError::Missing);
    };
    // 形如 `a/../b` 的写法已被上面的 components 判定拦掉；这里 canonicalize 失败
    // 只可能是「文件不存在」，报 Missing 才让用户知道该补哪个文件。
    let Ok(real_file) = engine_dir.join(relative).canonicalize() else {
        return Err(EngineAssetError::Missing);
    };
    if real_file.starts_with(&real_dir) {
        Ok(real_file)
    } else {
        // 符号链接 / 8.3 短名把「目录内」指到了目录外：这才是真正的越界。
        Err(EngineAssetError::Traversal)
    }
}

/// Win32 命中测试码里的 8 个缩放边 / 角（`HT*` 常量，值同 `windows` crate）。
pub const HT_EDGE_LEFT: u32 = 10;
pub const HT_EDGE_RIGHT: u32 = 11;
pub const HT_EDGE_TOP: u32 = 12;
pub const HT_EDGE_TOPLEFT: u32 = 13;
pub const HT_EDGE_TOPRIGHT: u32 = 14;
pub const HT_EDGE_BOTTOM: u32 = 15;
pub const HT_EDGE_BOTTOMLEFT: u32 = 16;
pub const HT_EDGE_BOTTOMRIGHT: u32 = 17;

/// 页面报的方向 → Win32 命中测试码；未知方向返回 `None`（调用方直接忽略）。
///
/// 把这条映射做成纯函数，是为了能在没有窗口的场合验「8 个方向都对得上」——
/// 一旦这里错位，用户抓右下角会被当成左上角，窗口会朝反方向跳。
pub fn edge_hit_test(edge: &str) -> Option<u32> {
    match edge {
        "n" => Some(HT_EDGE_TOP),
        "s" => Some(HT_EDGE_BOTTOM),
        "e" => Some(HT_EDGE_RIGHT),
        "w" => Some(HT_EDGE_LEFT),
        "ne" => Some(HT_EDGE_TOPRIGHT),
        "nw" => Some(HT_EDGE_TOPLEFT),
        "se" => Some(HT_EDGE_BOTTOMRIGHT),
        "sw" => Some(HT_EDGE_BOTTOMLEFT),
        _ => None,
    }
}

/// 自定义源的 host 页地址（与 [`HOST_HTML`] 里的资源地址同源）。
pub const HOST_ORIGIN: &str = "https://lunac.pet";
pub const HOST_PAGE_URL: &str = "https://lunac.pet/host.html";

pub fn mime_of(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        _ => "application/octet-stream",
    }
}

/// host 页面：透明背景 + 图片 / Live2D 两条渲染路径 + 右键菜单 + 拖动 / 滚轮缩放。
///
/// 与 v1 `pet.ts` 的对齐点：
///   · 形象二选一（`model` 优先）、空状态提示、图片「呼吸感」、滚轮以指针为锚缩放；
///   · 左键按住拖动窗口（v1 `getCurrentWindow().startDragging()`）；未拖动的一次点击
///     播放模型自带的第一个动作组（v1 用热键播动作，这里给一个无需控制台的入口）；
///   · 右键菜单：打开控制台 / 隐藏桌宠 / 退出桌宠（v1 菜单的「设置 / 关闭」两项的 v2 版）。
pub const HOST_HTML: &str = include_str!("pet/host.html");

// ══════════════════════════════════════════════════════════════════
//  跨线程状态（窗口线程 ↔ Flutter 主线程）
// ══════════════════════════════════════════════════════════════════

static PET_HWND: AtomicIsize = AtomicIsize::new(0);
static PET_OPEN: AtomicBool = AtomicBool::new(false);
/// 窗口线程「代际」：每起一个新线程 +1。
///
/// 线程退出时只允许**自己那一代**清句柄 / 标志（见 `windows_host::GenGuard`）：
/// WebView2 崩过一次后我们会重建，旧线程收尾时若照旧 `PET_HWND.store(0)`，
/// 就把新窗口的句柄抹了 —— 之后所有 `notify_window` 都打空。
static PET_GEN: AtomicUsize = AtomicUsize::new(0);
static PET_ERROR: Mutex<Option<String>> = Mutex::new(None);
static PET_EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// 待转发给 WebView 的「模型调试」指令（Flutter 线程写、窗口线程取）。
static PET_DEBUG_OUT: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// 待转发给 WebView 的「穿透态 Alt+右键」**屏幕坐标**（鼠标钩子线程写、窗口线程取）。
///
/// 换算成页面 CSS 坐标需要窗口矩形与 DPI，那两样只有窗口线程知道（见
/// `WM_PET_ALT_RCLICK` 分支），所以这里只存原始屏幕坐标。
static ALT_RCLICKS: Mutex<Vec<(i32, i32)>> = Mutex::new(Vec::new());
/// 原生右键菜单要在哪弹出（Alt+右键 的屏幕坐标；页面右键走 `None` = 当前光标）。
static CONTEXT_MENU_AT: Mutex<Option<(i32, i32)>> = Mutex::new(None);

/// 控制台窗口（Item 5）：与 [`PET_HWND`] **完全独立**的第二个 Win32 + WebView2 窗。
/// 拖它只动它自己，开关它也不碰显示窗的矩形。
static CONSOLE_HWND: AtomicIsize = AtomicIsize::new(0);
static CONSOLE_OPEN: AtomicBool = AtomicBool::new(false);
/// 控制台线程代际（语义同 [`PET_GEN`]）。
static CONSOLE_GEN: AtomicUsize = AtomicUsize::new(0);
/// 「更换形象」点了但控制台还没建好：等它 `console-ready` 时补投一次焦点请求。
static CONSOLE_FOCUS_MODEL: AtomicBool = AtomicBool::new(false);

// ── 事件驱动主动反应（CMD-062 Item 1）────────────────────────────
/// 调度线程是否已经起着（窗口关掉后要能退出，窗口重开再起一个新线程）。
static PROACTIVE_RUNNING: AtomicBool = AtomicBool::new(false);
/// 用户上次「跟我说话」的毫秒时刻（聊天 / 手动主动反应都会刷新它）。
/// 自适应退避拿它判断「上一轮主动后用户有没有理我」。
static PROACTIVE_LAST_INTERACTION: Mutex<u64> = Mutex::new(0);
/// 当前退避时长（毫秒）：5min 起，没人理就翻倍到 40min 封顶。
static PROACTIVE_COOLDOWN_MS: Mutex<u64> = Mutex::new(0);

/// 显示窗最近一次上报的**模型元数据**（`model-meta`：参数 / 表情 / 物理 / 部件）。
///
/// 显示窗是唯一能拿到引擎实例的那一侧，控制台只能拿副本：所以这里缓存一份最新值，
/// 控制台开窗 / 重开 / 切页时都能立刻回填调试页，不必等模型重新挂载。
static MODEL_META: Mutex<Option<Value>> = Mutex::new(None);

/// 缓存显示窗上报的模型元数据（`model-meta`），并转给控制台的调试页。
fn cache_model_meta(meta: Value) {
    if let Ok(mut slot) = MODEL_META.lock() {
        *slot = Some(meta.clone());
    }
    push_broadcast(true, json!({ "type": "model-meta", "meta": meta }));
}

/// 控制台要元数据时取缓存的副本（没有就是 `null`）。
fn cached_model_meta() -> Value {
    MODEL_META
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .unwrap_or(Value::Null)
}

/// 控制台窗逻辑尺寸（v1「独立控制台」的 780×720）。
pub const CONSOLE_WIN_W: f64 = 780.0;
pub const CONSOLE_WIN_H: f64 = 720.0;
/// 控制台页地址：同一个 host 页面走 `?mode=console` 分支（Item 5）。
pub const CONSOLE_PAGE_URL: &str = "https://lunac.pet/host.html?mode=console";

/// 广播给两个窗口（显示窗 + 控制台）的一条消息。
///
/// 为什么要队列而不是直接 `PostWebMessageAsJson`：`ICoreWebView2` 不是 `Send`，
/// 只有窗口线程能碰它；而状态变更来自 Flutter 线程（`say` / `apply_json` / 导入模型）。
/// 所以这里只入队 + 往各窗口 `PostMessage(WM_PET_BROADCAST)`，由窗口线程取走。
/// 两个窗口在同一线程，因此「每个 hwnd 一条读游标」就够，不存在并发竞态。
struct Broadcast {
    items: Vec<(bool, String)>,
    cursors: std::collections::HashMap<isize, usize>,
}

impl Broadcast {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            cursors: std::collections::HashMap::new(),
        }
    }
}

/// 队列上限：超了就把旧消息丢掉（这些消息都是「当前状态快照」，丢旧的没语义损失）。
const BROADCAST_CAP: usize = 512;

static BROADCAST: std::sync::LazyLock<Mutex<Broadcast>> =
    std::sync::LazyLock::new(|| Mutex::new(Broadcast::new()));

fn push_broadcast(console_only: bool, value: Value) {
    if let Ok(mut queue) = BROADCAST.lock() {
        queue.items.push((console_only, value.to_string()));
        if queue.items.len() > BROADCAST_CAP {
            let drop = queue.items.len() - BROADCAST_CAP;
            queue.items.drain(..drop);
            // 游标整体前移，免得读游标越界后一条消息都取不到。
            for cursor in queue.cursors.values_mut() {
                *cursor = cursor.saturating_sub(drop);
            }
        }
    }
    notify_broadcast();
}

/// 窗口线程取走「还没给这个窗口投递过」的消息（控制台独享的消息只给控制台）。
///
/// `key` 是窗口句柄的 `isize` 值 —— 这一层不认 `HWND`（只有窗口线程那个模块认），
/// 好让纯逻辑的单测也能覆盖游标行为。
fn drain_broadcast(key: isize, is_console: bool) -> Vec<String> {
    let Ok(mut queue) = BROADCAST.lock() else {
        return Vec::new();
    };
    let cursor = *queue.cursors.get(&key).unwrap_or(&0);
    let total = queue.items.len();
    let mut out = Vec::with_capacity(total.saturating_sub(cursor));
    for (console_only, payload) in queue.items.iter().skip(cursor) {
        if *console_only && !is_console {
            continue;
        }
        out.push(payload.clone());
    }
    queue.cursors.insert(key, total);
    out
}

fn forget_broadcast_cursor(key: isize) {
    if let Ok(mut queue) = BROADCAST.lock() {
        queue.cursors.remove(&key);
    }
}

/// 把一条消息广播给**两个**窗口（显示窗 + 控制台，控制台没开就只给显示窗）。
pub fn broadcast_value(value: Value) -> bool {
    push_broadcast(false, value);
    PET_OPEN.load(Ordering::SeqCst)
}

/// 让两个窗口都去把队列取走（消息号与窗口无关，各自处理自己的那份）。
fn notify_broadcast() {
    notify_window(WM_PET_BROADCAST, 0);
    notify_console(WM_PET_BROADCAST, 0);
}

fn notify_console(msg: u32, wparam: usize) {
    let raw = CONSOLE_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        let hwnd = HWND(raw as *mut std::ffi::c_void);
        let _ = PostMessageW(Some(hwnd), msg, WPARAM(wparam), LPARAM(0));
    }
    #[cfg(not(windows))]
    let _ = (msg, wparam);
}

/// 可执行文件所在目录（配置 / 人格 / 记忆 / 插件桶的相对根）。
pub fn exe_root() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

fn push_event(value: Value) {
    if let Ok(mut list) = PET_EVENTS.lock() {
        list.push(value.to_string());
    }
}

fn set_error(message: impl Into<String>) {
    let message = message.into();
    // 桌宠窗是独立线程：失败原因必须能落到 stderr（`flutter run` / 排障时看得到）。
    eprintln!("[lunac-pet] {message}");
    if let Ok(mut slot) = PET_ERROR.lock() {
        *slot = Some(message.clone());
    }
    push_event(json!({ "type": "error", "message": message }));
}

/// 运行时状态（控制台 / 测试用）。
pub fn state_json() -> String {
    let error = PET_ERROR.lock().ok().and_then(|e| e.clone());
    json!({
        "open": PET_OPEN.load(Ordering::SeqCst),
        "error": error,
    })
    .to_string()
}

/// 配置 JSON（控制台读取）。
pub fn config_json() -> String {
    serde_json::to_string(&load_config(&exe_root())).unwrap_or_else(|_| "{}".to_string())
}

/// 合并保存：调用方只传关心的字段，其余沿用盘上那份。
///
/// 返回保存后的完整配置 JSON；坏 JSON 返回 `{"error": "..."}`。
pub fn apply_json(patch: &str) -> String {
    let root = exe_root();
    let current = load_config(&root);
    let mut merged = match serde_json::to_value(&current) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let incoming: Value = match serde_json::from_str(patch) {
        Ok(v) => v,
        Err(e) => return json!({ "error": format!("配置不是合法 JSON：{e}") }).to_string(),
    };
    if let Value::Object(map) = incoming {
        for (k, v) in map {
            merged.insert(k, v);
        }
    } else {
        return json!({ "error": "配置必须是 JSON 对象" }).to_string();
    }
    let text = Value::Object(merged).to_string();
    let cfg = parse_config(&text);
    if let Err(e) = save_config(&root, &cfg) {
        return json!({ "error": e }).to_string();
    }
    // 两个窗口都要跟着变（显示窗重绘、控制台的输入框回填）。
    push_broadcast(false, json!({ "type": "apply", "config": config_with_extra_motions(&cfg) }));
    // P0：光广播不够 —— `/fs/<hex>` 的白名单读的是窗口线程自己的 `UI.config`，
    // 新模型刚导入时那份还是旧的 ⇒ 换形象后所有纹理 403。落盘之后必须让窗口线程
    // 重新从盘上读一遍（`WM_PET_APPLY` → `apply_from_disk`）。
    notify_window(WM_PET_APPLY, 0);
    serde_json::to_string(&cfg).unwrap_or_else(|_| "{}".to_string())
}

fn notify_window(msg: u32, wparam: usize) {
    let raw = PET_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        let hwnd = HWND(raw as *mut std::ffi::c_void);
        let _ = PostMessageW(Some(hwnd), msg, WPARAM(wparam), LPARAM(0));
    }
    #[cfg(not(windows))]
    let _ = (msg, wparam);
}

/// 通知显示窗线程重新注册系统热键（`lunac.pet.json` 落盘后调用）。
///
/// `RegisterHotKey` 绑在显示窗线程的消息队列上，跨线程直调静默失败 —— 这里只投消息。
/// daemon 的 `POST /api/pet/hotkeys` 改成只写 `lunac.pet.json` 之后，它必须自己发这条，
/// 否则新录的热键要重启桌宠才生效。
pub fn notify_hotkeys_reload() {
    notify_window(WM_PET_RELOAD_HOTKEYS, 0);
}

/// 鼠标钩子命中「Alt+右键」时由 `mouse_hook` 的消息泵线程调用（窗口线程会换来
/// 页面 CSS 坐标再投给 WebView）。
///
/// 窗口不在时直接丢弃 —— 没有窗就没有菜单可唤出，攒着只会恢复时突然弹一串。
pub fn deliver_alt_rclick(x: i32, y: i32) {
    let raw = PET_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    // CMD-076 Item 4：只认「光标就在桌宠窗矩形里」的 Alt+右键。
    // 全局钩子会看到整块屏幕上的每一次右键；不按窗口矩形过滤的话，用户在浏览器 /
    // 游戏里按 Alt+右键也会把桌宠菜单叫出来。
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{HWND, RECT};
        use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(HWND(raw as *mut std::ffi::c_void), &mut rect) }.is_err() {
            return;
        }
        if x < rect.left || x > rect.right || y < rect.top || y > rect.bottom {
            return;
        }
    }
    if let Ok(mut list) = ALT_RCLICKS.lock() {
        list.push((x, y));
    } else {
        return;
    }
    notify_window(WM_PET_ALT_RCLICK, 0);
}

/// 显示桌宠（没有窗口就先起线程）。返回当前状态 JSON。
pub fn show() -> String {
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.visible = true;
    let _ = save_config(&root, &cfg);
    if PET_HWND.load(Ordering::SeqCst) == 0 {
        spawn_window();
    } else {
        // 窗口可能被别的应用压在最底下：WM_PET_SHOW 里会抬 z 序（不只是 ShowWindow）。
        notify_window(WM_PET_SHOW, 0);
    }
    state_json()
}

/// 隐藏桌宠（保留窗口与引擎）。
pub fn hide() -> String {
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.visible = false;
    let _ = save_config(&root, &cfg);
    notify_window(WM_PET_HIDE, 0);
    state_json()
}

/// 退出桌宠：销毁窗口与 WebView2（进程内的线程随之结束）。
pub fn quit() -> String {
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.visible = false;
    let _ = save_config(&root, &cfg);
    // 控制台是独立窗：退出桌宠必须一起关，否则会剩一个孤零零的控制台和它的
    // msedgewebview2 进程（Item 5 的「零泄漏」）。
    close_console();
    notify_window(WM_PET_QUIT, 0);
    state_json()
}

/// 进程退出前的**快速**收尾（CMD-076 Item 1，由 `lib.rs` 的 `lunac_log_shutdown` 调）。
///
/// 为什么必须有它：`ExitProcess` 不会等 WebView2 的窗口线程走完 `WM_DESTROY`，
/// 桌宠 / 控制台开着时直接退出，`msedgewebview2` 子进程和挂在窗口线程上的 COM
/// 控制器会把进程卡在析构里（表现就是「关 Lunac 要黑屏卡几秒」）。这里按三步走：
///
///   1. 两个窗口先 `ShowWindow(SW_HIDE)`：视觉上 0ms 消失，不等任何清理；
///   2. 停掉全局鼠标钩子、主动反应调度线程与语音服务（钩子回调是本进程静态函数，
///      留着不卸，进程退出瞬间系统回调打过来就是崩溃）；
///   3. 投 `WM_PET_CONSOLE_CLOSE` / `WM_PET_QUIT`，最多等 **400ms**（20ms 一片
///      轮询 `PET_OPEN` / `CONSOLE_OPEN`）。超时也直接返回 —— 宁可少等，绝不挂死。
pub fn shutdown() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
        for raw in [
            PET_HWND.load(Ordering::SeqCst),
            CONSOLE_HWND.load(Ordering::SeqCst),
        ] {
            if raw != 0 {
                let _ = ShowWindow(HWND(raw as *mut std::ffi::c_void), SW_HIDE);
            }
        }
    }
    // 后台定时器 / 钩子先停：窗口线程接下来要收尾，别让它们再投消息进来。
    crate::mouse_hook::stop();
    stop_proactive_worker();
    let _ = crate::pet_voice::stop_service_json();
    // 两个窗口各自走自己的关闭消息（控制台是独立线程、独立 HWND）。
    close_console();
    notify_window(WM_PET_QUIT, 0);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(400);
    while std::time::Instant::now() < deadline {
        if !PET_OPEN.load(Ordering::SeqCst) && !CONSOLE_OPEN.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// 设置穿透 / 置顶（先落盘，再让窗口线程套用）。
pub fn set_click_through(on: bool) -> String {
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.click_through = on;
    let _ = save_config(&root, &cfg);
    notify_window(WM_PET_APPLY, 0);
    state_json()
}

pub fn set_topmost(on: bool) -> String {
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.topmost = on;
    let _ = save_config(&root, &cfg);
    notify_window(WM_PET_APPLY, 0);
    state_json()
}

/// 「恢复默认」：scale / 偏移 / 旋转一起回初值（两个窗口都套用）。
///
/// CMD-062 Item 4：右键菜单的「重置模型大小」与页面 `reset-shape` 走同一份实现 ——
/// 之前菜单项发的是 `reset-shape` 而页面等的是 `shape-reset`，两边对不上，
/// 于是「点了没反应、也没落盘」。
pub fn reset_shape_now() {
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.scale = 1.0;
    cfg.offset_x = 0.0;
    cfg.offset_y = 0.0;
    cfg.rotation = 0.0;
    cfg = cfg.normalize();
    let _ = save_config(&root, &cfg);
    broadcast_value(json!({
        "type": "apply",
        "config": config_with_extra_motions(&cfg),
    }));
    // 显示窗自己也要把内存态与引擎对齐（`apply` 只改配置，不重挂模型）。
    send_page_message(json!({ "type": "shape-reset-local" }));
    // 控制台的滑条 / 数字框也要立刻回到默认位置。
    push_broadcast(true, json!({
        "type": "shape-reset",
        "scale": cfg.scale,
        "offsetX": cfg.offset_x,
        "offsetY": cfg.offset_y,
        "rotation": cfg.rotation,
    }));
    notify_window(WM_PET_APPLY, 0);
}

/// 把盘上某条热键的 `enabled` 改成 `active`（用户 2026-12-01）。
///
/// 找条目的顺序：`id` → `keys` → `name`。**只改这一条的 `enabled`**，
/// 而且是「读盘 → 改一条 → 写盘」：页面以前发的是整表覆盖（`hotkeys-save`），
/// 一次旧快照就能把别条刚打开的开关抹掉 —— 这正是「打开一个、另一个掉回去」。
pub fn set_hotkey_enabled(
    dir: &std::path::Path,
    id: &str,
    keys: &str,
    name: &str,
    active: bool,
) -> Result<Vec<Value>, String> {
    let mut list = read_hotkeys(dir);
    let Some(index) = list
        .iter()
        .position(|entry| hotkey_entry_matches(entry, id, keys, name))
    else {
        return Err("没找到这条热键".to_string());
    };
    if let Value::Object(map) = &mut list[index] {
        map.insert("enabled".to_string(), Value::Bool(active));
    }
    persist_hotkeys(dir, &list)?;
    if let Ok(mut slot) = HOTKEY_TABLE.lock() {
        *slot = list.clone();
    }
    // 开关打开 ⇔ 这条的效果也算「套上了」：下一次按快捷键就是把它撤回来。
    set_hotkey_effect(index, active);
    Ok(list)
}

/// 整表改写开关：`active=false` 就是「全部关闭」。
///
/// 修复前导入的模型会在盘上留下一排 `enabled: true`（那时候导入是照搬 VTS 的
/// `IsActive`）。用户 2026-12-01：「导入进来就得是关的」—— 给页面一个一次归零的口子，
/// 比让用户一条条去关更像话。整表一次写盘，写完全部按新值生效。
pub fn set_all_hotkeys_enabled(dir: &std::path::Path, active: bool) -> Result<Vec<Value>, String> {
    let mut list = read_hotkeys(dir);
    for entry in &mut list {
        if let Value::Object(map) = entry {
            map.insert("enabled".to_string(), Value::Bool(active));
        }
    }
    persist_hotkeys(dir, &list)?;
    if let Ok(mut slot) = HOTKEY_TABLE.lock() {
        *slot = list.clone();
    }
    if let Ok(mut slot) = HOTKEY_EFFECT.lock() {
        *slot = list
            .iter()
            .map(|entry| entry.get("enabled").and_then(Value::as_bool).unwrap_or(false))
            .collect();
    }
    Ok(list)
}

/// 整表开关的 JSON 口子（Dart 面板用）：`{"enabled":false}` → 全部关闭。
pub fn set_all_hotkeys_enabled_json(model_path: &str, spec: &str) -> String {
    let active = serde_json::from_str::<Value>(spec)
        .ok()
        .and_then(|value| value.get("enabled").and_then(Value::as_bool))
        .unwrap_or(false);
    let dir = match pet_model_dir(model_path) {
        Ok(dir) => dir,
        Err(e) => return json!({ "ok": false, "error": e }).to_string(),
    };
    match set_all_hotkeys_enabled(&dir, active) {
        Ok(list) => json!({ "ok": true, "hotkeys": list }).to_string(),
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

/// 这条热键是不是 `id` / `keys` / `name` 指的那一条（哪个能对上就算）。
fn hotkey_entry_matches(entry: &Value, id: &str, keys: &str, name: &str) -> bool {    let entry_id = entry.get("id").and_then(Value::as_str).unwrap_or("");
    if !id.is_empty() && entry_id == id {
        return true;
    }
    let entry_keys = entry.get("keys").and_then(Value::as_str).unwrap_or("");
    if !keys.is_empty() && entry_keys.eq_ignore_ascii_case(keys) {
        return true;
    }
    let entry_name = entry.get("name").and_then(Value::as_str).unwrap_or("");
    !name.is_empty() && entry_name == name
}

/// 整表保存时把每条 `enabled` 换成**盘上那条**的值；盘上没有的新条目一律写**关**。
///
/// 用户 2026-12-01：整表保存（录键位 / 改动作类型 / 删条目 / 导入 / 面板整表回写）
/// **不许顺带改开关** —— 开关只能由 [`set_hotkey_enabled`] 改。以前这里对「盘上没有
/// 的新条目」保留页面传进来的值，于是页面拿着一份 `enabled: true` 的旧快照整表写盘
/// 就能把别条刚打开的开关点亮 / 抹掉；现在新条目强制 `false`：导入和新建一律默认关闭。
fn merge_enabled_from_disk(dir: &std::path::Path, incoming: Vec<Value>) -> Vec<Value> {
    let disk = read_hotkeys(dir);
    incoming
        .into_iter()
        .map(|entry| {
            let id = entry.get("id").and_then(Value::as_str).unwrap_or("");
            let keys = entry.get("keys").and_then(Value::as_str).unwrap_or("");
            let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
            let enabled = disk
                .iter()
                .find(|old| hotkey_entry_matches(old, id, keys, name))
                .and_then(|old| old.get("enabled").cloned())
                .unwrap_or(Value::Bool(false));
            match entry {
                Value::Object(mut map) => {
                    map.insert("enabled".to_string(), enabled);
                    Value::Object(map)
                }
                entry => entry,
            }
        })
        .collect()
}

/// 单条热键开关的 JSON 口子（Dart 面板用；控制台走 `hotkeys-set-enabled`）。
///
/// 入参 `{"id":..,"keys":..,"name":..,"enabled":true,"action":{..}}`，
/// 回 `{"ok":true,"hotkeys":[…整表…]}` 或 `{"ok":false,"error":…}`。
/// 面板拿回执里的整表刷新界面，开关状态永远以盘为准。
pub fn set_hotkey_enabled_json(model_path: &str, spec: &str) -> String {
    let value: Value = match serde_json::from_str(spec) {
        Ok(value @ Value::Object(_)) => value,
        _ => return json!({ "ok": false, "error": "开关指令必须是 JSON 对象" }).to_string(),
    };
    let dir = match pet_model_dir(model_path) {
        Ok(dir) => dir,
        Err(e) => return json!({ "ok": false, "error": e }).to_string(),
    };
    let id = value.get("id").and_then(Value::as_str).unwrap_or("");
    let keys = value.get("keys").and_then(Value::as_str).unwrap_or("");
    let name = value.get("name").and_then(Value::as_str).unwrap_or("");
    let active = value.get("enabled") == Some(&Value::Bool(true));
    match set_hotkey_enabled(&dir, id, keys, name, active) {
        Ok(list) => {
            // 效果跟着开关走（与控制台 `hotkeys-set-enabled` 同一语义）：
            // 开 = 立刻套上，关 = 撤回它留下的状态。
            broadcast_value(json!({
                "type": "hotkey-toggle",
                "active": active,
                "action": value.get("action").cloned().unwrap_or(Value::Null),
            }));
            json!({ "ok": true, "hotkeys": list }).to_string()
        }
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

/// 整表写盘前的热键表（面板 / FFI 路径）：归一化 + 保留盘上的开关 + 新条目默认关。
///
/// 解析不出 `{"hotkeys":[…]}` 时原样返回 —— 那是别的旁挂文件 / 坏输入，
/// 不该被这里悄悄改写。
fn hotkey_payload_for_write(model_path: &str, json_text: &str) -> String {
    let Ok(Value::Object(mut root)) = serde_json::from_str::<Value>(json_text) else {
        return json_text.to_string();
    };
    let Some(Value::Array(items)) = root.get("hotkeys").cloned() else {
        return json_text.to_string();
    };
    let Ok(dir) = pet_model_dir(model_path) else {
        return json_text.to_string();
    };
    let normalized = normalize_hotkeys(Some(&Value::Array(items)));
    let merged = merge_enabled_from_disk(&dir, normalized);
    root.insert("hotkeys".to_string(), Value::Array(merged));
    Value::Object(root).to_string()
}

/// 热键表里某条的动作（`None` = 下标越界 / 没有 `action`）。
///
/// CMD-065：当前生产路径不再调用它（动作由 `hotkey_entry_at` 直接读整条），
/// 只保留给单元测试，避免 `cargo check --release` 报 `dead_code`。
#[cfg(test)]
#[allow(dead_code)]
pub fn hotkey_action_at(index: usize) -> Option<Value> {
    let entry = hotkey_entry_at(index)?;
    entry.get("action").cloned()
}

/// 重置位置：清掉记住的坐标，窗口线程会挪到默认位置（主屏右下）。
pub fn reset_position() -> String {
    let root = exe_root();
    let mut cfg = load_config(&root);
    cfg.pos_x = None;
    cfg.pos_y = None;
    let _ = save_config(&root, &cfg);
    notify_window(WM_PET_RESET_POS, 0);
    state_json()
}

// ══════════════════════════════════════════════════════════════════
//  独立控制台窗口（Item 5）
// ══════════════════════════════════════════════════════════════════

/// 确保桌宠显示并打开**独立控制台窗口**（`CONSOLE_HWND`，`?mode=console`）。
///
/// 与显示窗完全解耦：这里只起 / 唤醒控制台自己的窗口线程，**不移动也不缩放**
/// `PET_HWND` —— 用户拖动控制台标题栏、开关控制台，桌宠该在哪还在哪。
pub fn open_console() -> String {
    if PET_HWND.load(Ordering::SeqCst) == 0 {
        // 显示窗没开：先把它起起来（气泡 / 动作要落在显示窗上）。
        let _ = show();
    } else {
        // 显示窗存在但可能被 hide() 藏了、或者被别的窗口压住：这里**总是**抬一次。
        let root = exe_root();
        let mut cfg = load_config(&root);
        if !cfg.visible {
            cfg.visible = true;
            let _ = save_config(&root, &cfg);
        }
        // 被别的应用盖住时，光 ShowWindow 不会置前：WM_PET_SHOW 里会做
        // SW_SHOWNOACTIVATE + 抬 z 序。
        notify_window(WM_PET_SHOW, 0);
    }
    if CONSOLE_HWND.load(Ordering::SeqCst) == 0 {
        spawn_console();
    } else {
        // 控制台已存在：先抢前台权限，再让窗口线程 SW_RESTORE + 抬 z 序 + SetForegroundWindow。
        #[cfg(windows)]
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{
                AllowSetForegroundWindow, ASFW_ANY,
            };
            // 跨进程（Flutter → 桌宠窗）抢前台必须显式授权，否则 SetForegroundWindow 只闪任务栏。
            let _ = AllowSetForegroundWindow(ASFW_ANY);
        }
        notify_console(WM_PET_CONSOLE_SHOW, 0);
    }
    json!({ "ok": true, "open": true }).to_string()
}

/// 关掉控制台窗（`quit()` 与页面上的关闭按钮都走这里）。
fn close_console() {
    if CONSOLE_HWND.load(Ordering::SeqCst) != 0 {
        notify_console(WM_PET_CONSOLE_CLOSE, 0);
    }
}

fn spawn_console() {
    #[cfg(windows)]
    {
        let gen = CONSOLE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
        let spawned = std::thread::Builder::new()
            .name("lunac-pet-console".to_string())
            .spawn(move || {
                crate::log::info("[lunac-pet] 控制台窗线程启动");
                if let Err(e) = windows_host::run(windows_host::HostMode::Console, gen) {
                    crate::log::warn(format!("[lunac-pet] 控制台窗线程退出：{e}"));
                    set_error(format!("桌宠控制台启动失败：{e}"));
                    windows_host::clear_state(windows_host::HostMode::Console, gen);
                }
            });
        if spawned.is_err() {
            set_error("桌宠控制台线程创建失败");
        }
    }
    #[cfg(not(windows))]
    {
        set_error("当前平台还没有桌宠控制台实现（仅 Windows）");
    }
}

// ══════════════════════════════════════════════════════════════════
//  应用内目录选择器（`#picker`）的数据面
// ══════════════════════════════════════════════════════════════════

/// 主目录（Windows `%USERPROFILE%`，其它平台 `$HOME`）。
fn pet_home_dir() -> String {
    let home = if cfg!(windows) {
        std::env::var_os("USERPROFILE").map(std::path::PathBuf::from)
    } else {
        std::env::var_os("HOME").map(std::path::PathBuf::from)
    };
    match home {
        Some(path) => path.to_string_lossy().to_string(),
        None => String::new(),
    }
}

/// 空路径时落到的默认目录：当前模型的父目录 → 主目录 → 空串。
fn picker_default_dir() -> String {
    let root = exe_root();
    let cfg = load_config(&root);
    if !cfg.model.trim().is_empty() {
        if let Ok(dir) = pet_model_dir(&cfg.model) {
            return dir.to_string_lossy().to_string();
        }
    }
    pet_home_dir()
}

/// 一个目录下直接的 `*.model3.json` 文件名（排序后返回）。
fn model3_names_in(dir: &std::path::Path) -> Vec<String> {
    const CAP: usize = 200;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        if out.len() >= CAP {
            break;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if name.to_ascii_lowercase().ends_with(".model3.json") {
            out.push(name.to_string());
        }
    }
    out.sort_by_key(|name| name.to_ascii_lowercase());
    out
}

/// 目录选择器：列出 `path` 的快速访问 / 盘符 / 子目录 / 模型文件。
///
/// 返回 `{type:"dir-list", ok, path, parent, quick, drives, dirs, models, error}`。
/// 读不了的目录不让整个调用失败：`ok:false` + `error`，页面显示原因即可。
pub fn list_dir_json(path: &str) -> String {
    // 条目数 / 模型探测都只看到 200 个，超大目录不会因为这里卡住。
    const ENTRY_CAP: usize = 200;

    let mut target = path.trim().to_string();
    if target.is_empty() {
        target = picker_default_dir();
    }
    let dir = std::path::PathBuf::from(&target);
    let exists = !target.is_empty() && dir.is_dir();
    if !exists {
        target = picker_default_dir();
    }
    let dir = std::path::PathBuf::from(&target);
    let usable = !target.is_empty() && dir.is_dir();

    // 快速访问：只放真实存在的目录（与「此电脑」盘符同一口径）。
    let home = pet_home_dir();
    let mut quick: Vec<Value> = Vec::new();
    if !home.is_empty() {
        let base = std::path::PathBuf::from(&home);
        for (label, name) in [
            ("桌面", "Desktop"),
            ("下载", "Downloads"),
            ("文档", "Documents"),
            ("图片", "Pictures"),
            ("音乐", "Music"),
            ("视频", "Videos"),
        ] {
            let candidate = base.join(name);
            if candidate.is_dir() {
                quick.push(json!({
                    "label": label,
                    "path": candidate.to_string_lossy().to_string(),
                }));
            }
        }
    }
    // OneDrive 的位置由环境变量给出，不一定在主目录下。
    for key in ["OneDrive", "OneDriveConsumer"] {
        let Some(value) = std::env::var_os(key) else {
            continue;
        };
        let candidate = std::path::PathBuf::from(value);
        if candidate.is_dir() && !quick.iter().any(|item| item["label"] == "OneDrive") {
            quick.push(json!({
                "label": "OneDrive",
                "path": candidate.to_string_lossy().to_string(),
            }));
        }
    }

    let mut drives: Vec<String> = Vec::new();
    for code in b'A'..=b'Z' {
        let root = format!("{}:\\", code as char);
        if std::path::Path::new(&root).is_dir() {
            drives.push(root);
        }
    }

    let mut dirs: Vec<Value> = Vec::new();
    let mut models: Vec<String> = Vec::new();
    let mut error = String::new();
    if usable {
        match std::fs::read_dir(&dir) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    if dirs.len() >= ENTRY_CAP {
                        break;
                    }
                    // 每条自己兜底：NTFS junction / 无权限条目只跳过自己。
                    let path = entry.path();
                    if !path.is_dir() {
                        continue;
                    }
                    let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
                        continue;
                    };
                    let mut item_count = 0usize;
                    let mut has_model = false;
                    if let Ok(children) = std::fs::read_dir(&path) {
                        for child in children.flatten() {
                            if item_count >= ENTRY_CAP {
                                break;
                            }
                            item_count += 1;
                            let child_path = child.path();
                            if child_path.is_file() {
                                let lower = child_path
                                    .file_name()
                                    .and_then(|value| value.to_str())
                                    .map(|value| value.to_ascii_lowercase())
                                    .unwrap_or_default();
                                if lower.ends_with(".model3.json") {
                                    has_model = true;
                                }
                            }
                        }
                    }
                    dirs.push(json!({
                        "name": name,
                        "path": path.to_string_lossy().to_string(),
                        "hasModel": has_model,
                        "itemCount": item_count,
                    }));
                }
            }
            Err(e) => error = format!("读不了这个目录：{e}"),
        }
        dirs.sort_by_key(|item| {
            item["name"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase()
        });
        if error.is_empty() {
            models = model3_names_in(&dir);
        }
    } else if !target.is_empty() {
        error = "目录不存在".to_string();
    }

    let parent = match dir.parent() {
        Some(p) if usable => p.to_string_lossy().to_string(),
        _ => String::new(),
    };

    json!({
        "type": "dir-list",
        "ok": usable && error.is_empty(),
        "path": target,
        "parent": parent,
        "quick": quick,
        "drives": drives,
        "dirs": dirs,
        "models": models,
        "error": error,
    })
    .to_string()
}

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

/// 往桌宠 WebView 发一条消息（复用「模型调试」那条队列 + 窗口消息）。窗口没开返回 false。
pub fn send_page_message(value: Value) -> bool {
    let open = PET_HWND.load(Ordering::SeqCst) != 0;
    if open {
        if let Ok(mut queue) = PET_DEBUG_OUT.lock() {
            queue.push(value.to_string());
        }
        notify_window(WM_PET_DEBUG, 0);
    }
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
fn open_external(url: &str) -> bool {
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

// ── 事件驱动的主动反应（CMD-062 Item 1）────────────────────────────
//
// 不再有「每 N 分钟抓一次屏」的定时器：那个既吵又费钱，用户真正会注意到桌宠的时候
// 是**他刚换了个应用、或者离开很久刚回来**。所以调度线程只看两件事：
//   1. 前台窗口换人（去抖，忽略自己的两个窗和连续 Alt-Tab）；
//   2. 用户离开 ≥ 15 分钟后回来。
// 已经有输入（空闲 < 3s）说明人正在连着敲，这时候闭嘴。全屏 / 游戏 / 演示直接跳过。

/// 主动反应的退避常量（毫秒）：起步 5 分钟，没人理就翻倍，封顶 40 分钟。
const PROACTIVE_BASE_COOLDOWN_MS: u64 = 5 * 60 * 1000;
const PROACTIVE_MAX_COOLDOWN_MS: u64 = 40 * 60 * 1000;
/// 空闲多久算「刚回来」（15 分钟）。
const PROACTIVE_IDLE_RETURN_MS: u64 = 15 * 60 * 1000;
/// 空闲低于这个值 = 用户正在连续操作，不打扰。
const PROACTIVE_TYPING_BURST_MS: u64 = 3 * 1000;
/// 前台窗口切换的去抖窗口（Alt-Tab 连按不会每次都触发）。
const PROACTIVE_SWITCH_DEBOUNCE_MS: u64 = 8 * 1000;

/// 用户上次跟我说话（或点了「主动反应」）—— 退避据此判断「有人理我吗」。
pub fn mark_proactive_interaction() {
    if let Ok(mut slot) = PROACTIVE_LAST_INTERACTION.lock() {
        *slot = now_millis();
    }
    // 有人理我 ⇒ 退避回到最短。
    if let Ok(mut slot) = PROACTIVE_COOLDOWN_MS.lock() {
        *slot = PROACTIVE_BASE_COOLDOWN_MS;
    }
}

fn proactive_cooldown_ms() -> u64 {
    PROACTIVE_COOLDOWN_MS
        .lock()
        .map(|value| *value)
        .unwrap_or(PROACTIVE_BASE_COOLDOWN_MS)
        .clamp(PROACTIVE_BASE_COOLDOWN_MS, PROACTIVE_MAX_COOLDOWN_MS)
}

/// 触发之后把退避翻倍（没人理就越来越安静）。
fn grow_proactive_cooldown() {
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
fn system_idle_ms() -> u64 {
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
fn foreground_app() -> (String, String) {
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
fn fire_proactive(reason: &str) {
    mark_proactive_interaction();
    grow_proactive_cooldown();
    let root = exe_root();
    let shot = capture_screen_silent(&root)
        .ok()
        .map(|path| path.to_string_lossy().to_string())
        .unwrap_or_default();
    push_event(json!({
        "type": "pet-proactive",
        "message": proactive_prompt(reason),
        "path": shot,
    }));
}

/// 主动开口时发给 AI 的那句话。`reason` 只决定语气，不泄漏给用户。
fn proactive_prompt(reason: &str) -> String {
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
fn proactive_worker() {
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
        let cooled = now.saturating_sub(last_fire_at) >= cooldown;

        // 「刚回来」：空闲跨过 15 分钟门槛，并且这一轮只报一次。
        if idle >= PROACTIVE_IDLE_RETURN_MS {
            if !announced_idle {
                announced_idle = true;
                if cooled {
                    last_fire_at = now;
                    notify_window(WM_PET_PROACTIVE_TICK, 1);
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
        if !cooled {
            continue;
        }
        last_fire_at = now;
        notify_window(WM_PET_PROACTIVE_TICK, 0);
    }
}

/// 起调度线程（窗口打开时调用一次；已经在跑就不重复起）。
fn start_proactive_worker() {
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
fn stop_proactive_worker() {
    PROACTIVE_RUNNING.store(false, Ordering::SeqCst);
}

/// 静默整屏抓图（CMD-060 Item 6）：纯 Win32 GDI，不开任何系统浮层。
///
/// 旧实现走 `crate::ocr::capture_screen()`，那条路会拉起 `ms-screenclip:`（Windows
/// 截图工具）并轮询剪贴板 —— 桌宠每「看一眼屏幕」用户就被弹一次截图浮层，还会卡住
/// 桌面。这里改成：`GetDC(NULL)` 取屏幕 DC → 兼容位图 → `BitBlt(SRCCOPY)` →
/// `GetDIBits` 拿 32 位**自顶向下**的 BGRA，交给 `image` 编码成 PNG。
/// 落点：`<缓存>/media/pet-screen/pet-screen-<毫秒>.png`（与 `pet-tts/` 同目录体系）。
pub fn capture_screen_silent(root: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let (width, height, pixels) = screen_bgra()?;
    save_screen_bgra(root, width, height, pixels)
}

/// 把一张 BGRA 全屏像素编码成 PNG 落到 `<缓存>/media/pet-screen/`。
///
/// 与抓屏本身分开：编码 / 落盘这段是纯函数，单测不必依赖「有可抓的桌面会话」
/// （CI / 无交互会话里 `BitBlt` 会直接失败，那不是本函数的错）。
pub fn save_screen_bgra(
    root: &std::path::Path,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
) -> Result<std::path::PathBuf, String> {
    if width == 0 || height == 0 {
        return Err("抓屏尺寸无效".to_string());
    }
    if pixels.len() != (width as usize) * (height as usize) * 4 {
        return Err("抓屏像素尺寸不匹配".to_string());
    }
    let dir = crate::paths::media_cache_dir(root).join("pet-screen");
    std::fs::create_dir_all(&dir).map_err(|e| format!("建抓屏目录失败：{e}"))?;
    let target = dir.join(format!("pet-screen-{}.png", now_millis()));
    // `screen_bgra` 已经把 BGRA 折成 RGBA 并补好不透明 alpha，这里直接编码。
    let buffer = image::RgbaImage::from_raw(width, height, pixels)
        .ok_or_else(|| "抓屏像素尺寸不匹配".to_string())?;
    buffer
        .save(&target)
        .map_err(|e| format!("写抓屏图片失败：{e}"))?;
    Ok(target)
}

/// 抓一张全屏 BGRA 像素（自顶向下，行优先）＋ 宽高。
#[cfg(windows)]
fn screen_bgra() -> Result<(u32, u32, Vec<u8>), String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        HGDIOBJ, SRCCOPY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    let width = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let height = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    if width <= 0 || height <= 0 {
        return Err("读不到屏幕尺寸".to_string());
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err("取屏幕 DC 失败".to_string());
        }
        // 每一条出口都要还句柄：GDI 句柄泄漏在常驻进程里迟早把 DC 配额吃光。
        let result = (|| -> Result<(u32, u32, Vec<u8>), String> {
            let mem = CreateCompatibleDC(Some(screen));
            if mem.is_invalid() {
                return Err("创建内存 DC 失败".to_string());
            }
            let bitmap = CreateCompatibleBitmap(screen, width, height);
            if bitmap.is_invalid() {
                let _ = DeleteDC(mem);
                return Err("创建兼容位图失败".to_string());
            }
            let previous = SelectObject(mem, HGDIOBJ(bitmap.0));
            let copied = BitBlt(
                mem, 0, 0, width, height, Some(screen), 0, 0, SRCCOPY,
            );
            let mut header = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    // 负高度 = 自顶向下：拿到的是第一行在前的像素，
                    // 与 `RgbaImage::from_raw` 的行序一致（不翻转）。
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut buffer = vec![0u8; (width as usize) * (height as usize) * 4];
            let lines = GetDIBits(
                mem,
                bitmap,
                0,
                height as u32,
                Some(buffer.as_mut_ptr() as *mut std::ffi::c_void),
                &mut header,
                DIB_RGB_COLORS,
            );
            // 先解绑再删位图：位图还选在 DC 里时 `DeleteObject` 会失败。
            let _ = SelectObject(mem, previous);
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(mem);
            if let Err(e) = copied {
                return Err(format!("抓屏位块传输失败：{e}"));
            }
            if lines == 0 {
                return Err("读取屏幕像素失败".to_string());
            }
            // BGRA → RGBA（`image` 的 `RgbaImage` 要 RGBA 顺序）。
            for pixel in buffer.chunks_exact_mut(4) {
                pixel.swap(0, 2);
                // GDI 给的 alpha 全是 0：PNG 里 0 alpha = 全透明，必须补成不透明。
                pixel[3] = 255;
            }
            Ok((width as u32, height as u32, buffer))
        })();
        let _ = ReleaseDC(None, screen);
        let _ = HWND::default();
        result
    }
}

#[cfg(not(windows))]
fn screen_bgra() -> Result<(u32, u32, Vec<u8>), String> {
    Err("当前平台没有原生抓屏实现（仅 Windows）".to_string())
}

/// 气泡「说一句」的四种形态（v1 `petBubble`）：整句 / 增量 / 结束 / 失败。
///
/// 四个口子只差一个 `type`，节奏由调用方决定（AI 回复是 `say` → `say-delta`*
/// → `say_done`；出错是 `say_error`）。返回值统一 `{ok, open}`，`ok` 就是
/// 「桌宠窗开着」（没开时值会丢 —— 没有窗就没有气泡，不攒）。
fn say_payload(value: Value) -> String {
    let open = PET_OPEN.load(Ordering::SeqCst);
    if open {
        // 走广播：显示窗画气泡，控制台的调试页也能看到同一句话（排障时不必来回切窗）。
        push_broadcast(false, value);
    }
    json!({ "ok": open, "open": open }).to_string()
}

/// 让桌宠在气泡里说一句完整的话（逐字输出）。
pub fn say(text: &str) -> String {
    say_payload(json!({ "type": "say", "text": text }))
}

/// 流式回复的一段增量（追加到气泡，不重播逐字动画）。
pub fn say_delta(text: &str) -> String {
    say_payload(json!({ "type": "say-delta", "text": text }))
}

/// 流式回复结束（去掉「思考中」）。
pub fn say_done() -> String {
    say_payload(json!({ "type": "say-done" }))
}

/// 流式回复失败（结束思考态并显示一句人话）。
pub fn say_error(text: &str) -> String {
    say_payload(json!({ "type": "say-error", "text": text }))
}

/// 弹出系统的「选择形象文件」对话框（v1 用 `@tauri-apps/plugin-dialog`，这里手写 Win32）。
/// 返回选中的绝对路径；取消 / 失败返回空串。
pub fn pick_file() -> String {
    #[cfg(windows)]
    unsafe {
        use windows::core::{PCWSTR, PWSTR};
        use windows::Win32::UI::Controls::Dialogs::{
            GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
            OPENFILENAMEW,
        };
        let filter: Vec<u16> = "形象图片 (*.png;*.jpg;*.jpeg;*.webp;*.gif)\0*.png;*.jpg;*.jpeg;*.webp;*.gif\0Live2D 模型 (*.model3.json)\0*.model3.json\0所有文件 (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
        let mut buffer = vec![0u16; 4096];
        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            lpstrFilter: PCWSTR(filter.as_ptr()),
            lpstrFile: PWSTR(buffer.as_mut_ptr()),
            nMaxFile: buffer.len() as u32,
            Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };
        if !GetOpenFileNameW(&mut ofn).as_bool() {
            return String::new();
        }
        let len = buffer.iter().position(|c| *c == 0).unwrap_or(0);
        String::from_utf16_lossy(&buffer[..len])
    }
    #[cfg(not(windows))]
    {
        String::new()
    }
}

pub fn model_info_json(path: &str) -> String {
    let info = read_model_info(std::path::Path::new(path));
    serde_json::to_string(&info).unwrap_or_else(|_| "{}".to_string())
}

/// 开启穿透前的确认文案（CMD-076 Item 4）。
///
/// 三处入口（控制台面板 / 原生右键菜单 / 热键）必须逐字一致：穿透开着时桌宠窗
/// 收不到鼠标，用户只能靠「Alt + 右键」把菜单叫回来 —— 不先说清楚就是把人锁在门外。
const CLICK_THROUGH_CONFIRM: &str =
    "开启鼠标穿透后，按住 Alt + 鼠标右键可呼出桌宠菜单，确定开启吗？";

/// 弹一个 Win32 原生确认框；只有点「是」才返回 true。
#[cfg(windows)]
fn confirm_click_through() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_ICONQUESTION, MB_TOPMOST, MB_YESNO,
    };
    let text: Vec<u16> = CLICK_THROUGH_CONFIRM
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let caption: Vec<u16> = "Lunac 桌宠"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_YESNO | MB_ICONQUESTION | MB_TOPMOST,
        ) == IDYES
    }
}

/// 执行一条热键的**宿主侧**动作（CMD-055 Item 4 / CMD-062 Item 3）。
///
/// `motion` / `expression` / `param` / `chain` 四类要动引擎，只有页面能做：那四种
/// 由调用方投 `hotkey-toggle` 交给显示窗。剩下的窗口类动作在这里落地 ——
/// 页面没有权限自己开控制台 / 关窗口。
///
/// 返回 `true` = 这条动作已经处理完（不需要页面再执行一遍）。
fn run_hotkey_host_action(action: &Value) -> bool {
    let kind = action
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    match kind.as_str() {
        "chat" => {
            // 热键唤起输入条（页面负责聚焦输入框）。
            send_page_message(json!({ "type": "chat-open" }));
            true
        }
        "console" => {
            let _ = open_console();
            true
        }
        "through" | "toggleThrough" => {
            let root = exe_root();
            let mut cfg = load_config(&root);
            let on = !cfg.click_through;
            // CMD-076 Item 4：开启前必须确认；取消则原地不动。
            if on && !confirm_click_through() {
                return true;
            }
            cfg.click_through = on;
            let _ = save_config(&root, &cfg);
            notify_window(WM_PET_APPLY, 0);
            true
        }
        "quit" => {
            let _ = quit();
            true
        }
        _ => false,
    }
}

// ── 窗口线程的消息号 ─────────────────────────────────────────────
const WM_PET_APPLY: u32 = 0x8000 + 10; // WM_APP + 10
const WM_PET_SHOW: u32 = 0x8000 + 11;
const WM_PET_HIDE: u32 = 0x8000 + 12;
const WM_PET_QUIT: u32 = 0x8000 + 13;
const WM_PET_RESET_POS: u32 = 0x8000 + 16;
const WM_PET_DRAG: u32 = 0x8000 + 17;
const WM_PET_DEBUG: u32 = 0x8000 + 18;
const WM_PET_ALT_RCLICK: u32 = 0x8000 + 19;
/// 「队列里有新消息，各窗口取自己那份」（两个窗口共用同一个号）。
const WM_PET_BROADCAST: u32 = 0x8000 + 20;
const WM_PET_CONSOLE_SHOW: u32 = 0x8000 + 21;
const WM_PET_CONSOLE_CLOSE: u32 = 0x8000 + 22;
const WM_PET_CONSOLE_DRAG: u32 = 0x8000 + 23;
/// WebView2 渲染进程失败 → 就地重建窗口内容（`ProcessFailed` 回调只负责投这个号）。
const WM_PET_REBUILD: u32 = 0x8000 + 24;
/// 拖右下角改尺寸（CMD-035 Item 1）：页面报相对位移，宿主改窗口。
const WM_PET_RESIZE: u32 = 0x8000 + 25;
/// 松手：把当前窗口尺寸落盘。
const WM_PET_RESIZE_END: u32 = 0x8000 + 26;
/// 显示 / 隐藏变化：让页面停 / 续 WebGL 循环。
const WM_PET_VISIBILITY: u32 = 0x8000 + 27;
/// 8 方向原生缩放：`WPARAM` 带 Win32 命中测试码（`HTTOP` 等）。
///
/// 页面只能报「用户按了哪条边」，真正在窗口外继续跟踪鼠标的是系统：
/// 收到就把这条消息改成 `WM_NCLBUTTONDOWN` 交还默认过程。
const WM_PET_RESIZE_EDGE: u32 = 0x8000 + 28;
/// 重读并重注册全局热键（CMD-060 Item 1 / 3）。
///
/// `RegisterHotKey` 绑的是**调用线程**的消息队列：从 Flutter 线程 / 导入线程直接调
/// `reload_hotkeys()` 注册出来的热键，显示窗永远收不到 `WM_HOTKEY`。所以导入、
/// 保存这些动作一律只投这条消息，真正注册发生在显示窗线程里。
const WM_PET_RELOAD_HOTKEYS: u32 = 0x8000 + 29;
/// 右键菜单（CMD-062 Item 4）：页面只报「用户按了右键」，菜单本体在窗口线程里
/// 用 Win32 原生弹出菜单画。必须走消息而不能在 WebView2 的 COM 回调里直接
/// `TrackPopupMenuEx` —— 那个调用带自己的消息泵，会把回调堵死。
const WM_PET_CONTEXT_MENU: u32 = 0x8000 + 30;
/// 事件驱动的主动反应（CMD-062 Item 1）：调度线程投一次「可以试试开口了」，
/// 真正的抓屏 + 推事件在窗口线程里做（抓屏要 GDI，不能压在消息回调里太久）。
const WM_PET_PROACTIVE_TICK: u32 = 0x8000 + 31;
// ── 全局热键（CMD-055 Item 4）──────────────────────────────────────
//
// Win32 的 `RegisterHotKey` 一次只认一个 `(id, mods, vk)`，而热键表是整表替换的：
// 所以每次「装载新表」都先把旧 id 全部 `UnregisterHotKey` 掉再逐个注册。
// 注册的 id 用 `HOTKEY_ID_BASE + 序号`，序号即热键在表里的位置 —— `WM_HOTKEY`
// 的 `wparam` 减掉基数就是那条热键的下标。
const HOTKEY_ID_BASE: i32 = 0x4C55; // "LU"

/// 当前已注册的热键 id → 它在热键表里的下标。
static HOTKEY_IDS: Mutex<Vec<(i32, usize)>> = Mutex::new(Vec::new());
/// 当前生效的热键表（`WM_HOTKEY` 收到后按 id 反查动作）。
static HOTKEY_TABLE: Mutex<Vec<Value>> = Mutex::new(Vec::new());
/// 「这条热键的效果是不是正套在模型上」——**只活在内存里**，不落盘（用户 2026-12-01）。
///
/// 以前把「效果」和开关的 `enabled` 当成同一个字段：按一下快捷键就翻一次 `enabled`
/// 并写盘，于是**执行动作等于改开关**，回到热键页看到开关自己变了。现在两件事分开：
/// `enabled` 只由用户在热键页改；按下快捷键只翻这份内存态，决定「套上 / 撤下」。
static HOTKEY_EFFECT: Mutex<Vec<bool>> = Mutex::new(Vec::new());

/// 改某条热键的内存效果态（越界静默忽略）。
fn set_hotkey_effect(index: usize, active: bool) {
    if let Ok(mut slot) = HOTKEY_EFFECT.lock() {
        if slot.len() <= index {
            slot.resize(index + 1, false);
        }
        slot[index] = active;
    }
}

/// 取某条热键的内存效果态（没有记录就用它的 `enabled` 兜底）。
/// （CMD-076 起按下热键走「翻转 + 落盘」，生产路径不再需要读；保留给单测口径。）
#[cfg(test)]
#[allow(dead_code)]
fn hotkey_effect_at(index: usize) -> bool {
    HOTKEY_EFFECT
        .lock()
        .ok()
        .and_then(|slot| slot.get(index).copied())
        .unwrap_or_else(|| {
            hotkey_entry_at(index)
                .and_then(|entry| entry.get("enabled").and_then(Value::as_bool))
                .unwrap_or(false)
        })
}

/// 按热键表注册全局热键（旧的全部先注销）。返回成功注册的条数。
///
/// 空 `keys` / 解析不出的组合 / 被系统占用的组合一律跳过 —— 热键本身仍留在
/// 表里（页面可见、可编辑），只是按下去不会触发。
fn register_hotkeys(hwnd: usize, hotkeys: &[Value]) -> usize {
    #[cfg(windows)]
    use windows::Win32::Foundation::HWND;
    #[cfg(windows)]
    use windows::Win32::UI::Input::KeyboardAndMouse::RegisterHotKey;
    unregister_hotkeys(hwnd);
    if let Ok(mut slot) = HOTKEY_TABLE.lock() {
        *slot = hotkeys.to_vec();
    }
    // 效果态基线 = 盘上的开关：开着的按「已套上」起步（下一次按快捷键就是撤回来）。
    if let Ok(mut slot) = HOTKEY_EFFECT.lock() {
        *slot = hotkeys
            .iter()
            .map(|entry| entry.get("enabled").and_then(Value::as_bool).unwrap_or(false))
            .collect();
    }
    if hwnd == 0 {
        return 0;
    }
    let mut ids: Vec<(i32, usize)> = Vec::new();
    for (index, entry) in hotkeys.iter().enumerate() {
        // CMD-062 Item 3：**`enabled: false` 的条目也要注册**。
        //
        // 页面的开关语义是「宿主总能收到 `WM_HOTKEY`，开 / 关由页面决定套上还是撤销」
        // （见 host.html 里那段 `hotkey-toggle` 的注释）。之前这里跳过停用条目，
        // 于是按下一条停用的热键连 `WM_HOTKEY` 都不会来 —— 开关永远打不开，
        // 表现为「按了没反应」。VTS 导进来的热键默认全是 `enabled: false`，
        // 所以整个导入结果都是死键。
        let keys = entry.get("keys").and_then(Value::as_str).unwrap_or("");
        let Some((mods, vk)) = parse_hotkey_combo(keys) else {
            continue;
        };
        let id = HOTKEY_ID_BASE + index as i32;
        #[cfg(windows)]
        {
            use windows::Win32::UI::Input::KeyboardAndMouse::HOT_KEY_MODIFIERS;
            let ok = unsafe {
                RegisterHotKey(
                    Some(HWND(hwnd as *mut std::ffi::c_void)),
                    id,
                    HOT_KEY_MODIFIERS(mods),
                    vk,
                )
            }
            .is_ok();
            if ok {
                ids.push((id, index));
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (mods, vk);
            ids.push((id, index));
        }
    }
    let count = ids.len();
    if let Ok(mut slot) = HOTKEY_IDS.lock() {
        *slot = ids;
    }
    count
}

/// 注销当前所有已注册的全局热键（窗口销毁 / 重新注册前调）。
fn unregister_hotkeys(hwnd: usize) {
    #[cfg(windows)]
    use windows::Win32::Foundation::HWND;
    #[cfg(windows)]
    use windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey;
    let ids = HOTKEY_IDS.lock().map(|mut l| std::mem::take(&mut *l)).unwrap_or_default();
    if hwnd == 0 {
        return;
    }
    for (id, _) in ids {
        #[cfg(windows)]
        {
            let _ = unsafe { UnregisterHotKey(Some(HWND(hwnd as *mut std::ffi::c_void)), id) };
        }
        #[cfg(not(windows))]
        {
            let _ = id;
        }
    }
}

/// `WM_HOTKEY` 的 `wparam` → 那条热键在表里的下标。
fn hotkey_index_of(id: i32) -> Option<usize> {
    HOTKEY_IDS
        .lock()
        .ok()?
        .iter()
        .find(|(registered, _)| *registered == id)
        .map(|(_, index)| *index)
}

/// 这条热键是不是「按一下就完事」的一次性动作（CMD-063）。
///
/// `chat` / `console` / `quit` 只执行、不翻 `enabled`；`expression` / `param` /
/// `motion` / `chain` 与穿透都是有状态的开关，照旧按一下切一次。
/// 认不出 `type` 的一律按开关处理——老配置里没有 `type` 的条目不会因此变成死键。
fn is_one_shot_hotkey(action: &Value) -> bool {
    matches!(
        action.get("type").and_then(Value::as_str).unwrap_or(""),
        "chat" | "console" | "quit"
    )
}

/// 按下某条热键时要执行的动作（`WM_HOTKEY` 分支调它）。
fn hotkey_entry_at(index: usize) -> Option<Value> {
    HOTKEY_TABLE.lock().ok()?.get(index).cloned()
}

/// 把某条热键的 `enabled` 翻转结果落盘（CMD-076 Item 3）。
///
/// 控制台没开时热键也必须能「开 / 关」：以前只翻内存里的效果态，控制台一开又从
/// 盘上读回旧开关，模型正套着表情、页面开关却显示关 —— 用户以为热键坏了。
/// 这里复用单条 `set_hotkey_enabled`（读盘 → 改这一条 → 写盘），成功返回新整表
/// （窗口线程顺手推给控制台，若开着就立刻同步）。写盘失败只记日志，效果仍照常套用。
fn persist_hotkey_enabled(index: usize, entry: &Value, active: bool) -> Option<Vec<Value>> {
    let root = exe_root();
    let cfg = load_config(&root);
    let dir = pet_model_dir(&cfg.model).ok()?;
    let id = entry.get("id").and_then(Value::as_str).unwrap_or("");
    let keys = entry.get("keys").and_then(Value::as_str).unwrap_or("");
    let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
    match set_hotkey_enabled(&dir, id, keys, name, active) {
        Ok(list) => {
            crate::log::info(format!(
                "[lunac-pet] 热键 #{index} 开关 → {}（已落盘）",
                if active { "开" } else { "关" }
            ));
            Some(list)
        }
        Err(e) => {
            crate::log::warn(format!("[lunac-pet] 热键 #{index} 开关落盘失败：{e}"));
            None
        }
    }
}

/// 从 `exe_root()` 读当前热键表并注册（启动、导入、保存后调用）。
pub fn reload_hotkeys() -> usize {
    let hwnd = PET_HWND.load(Ordering::SeqCst);
    let root = exe_root();
    let cfg = load_config(&root);
    let hotkeys = match pet_model_dir(&cfg.model) {
        Ok(dir) => read_hotkeys(&dir),
        Err(_) => Vec::new(),
    };
    register_hotkeys(hwnd.max(0) as usize, &hotkeys)
}

// 待处理的窗口尺寸位移（逻辑像素）。页面每帧投一条消息，宿主线程按序取走。
#[cfg(windows)]
thread_local! {
    static RESIZE_DELTA: std::cell::RefCell<(i32, i32)> = const { std::cell::RefCell::new((0, 0)) };
}

fn spawn_window() {
    #[cfg(windows)]
    {
        // 代际先自增再过给线程：新线程是「当前这一代」，旧线程收尾时比对不上就不动状态。
        let gen = PET_GEN.fetch_add(1, Ordering::SeqCst) + 1;
        let spawned = std::thread::Builder::new()
            .name("lunac-pet".to_string())
            .spawn(move || {
                crate::log::info("[lunac-pet] 显示窗线程启动");
                if let Err(e) = windows_host::run(windows_host::HostMode::Display, gen) {
                    crate::log::warn(format!("[lunac-pet] 显示窗线程退出：{e}"));
                    set_error(format!("桌宠窗启动失败：{e}"));
                    windows_host::clear_state(windows_host::HostMode::Display, gen);
                }
            });
        if spawned.is_err() {
            set_error("桌宠窗线程创建失败");
        }
    }
    #[cfg(not(windows))]
    {
        set_error("当前平台还没有桌宠窗口实现（仅 Windows）");
    }
}

#[cfg(windows)]
mod windows_host {
    use super::*;

    use std::cell::RefCell;

    use windows::core::{w, HSTRING, PCWSTR, Interface};
    use windows::Win32::Foundation::{
        COLORREF, E_POINTER, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{DwmEnableBlurBehindWindow, DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND};
    use windows::Win32::Graphics::Gdi::{
        CreateRectRgn, CreateSolidBrush, CreatePen, DeleteObject, DrawTextW, FillRect, GetDC,
        GetMonitorInfoW, GetStockObject, GetTextExtentPoint32W, LineTo, MonitorFromPoint,
        MoveToEx, ReleaseDC, SelectObject, SetBkMode, SetTextColor, UpdateWindow, DEFAULT_GUI_FONT,
        DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HGDIOBJ, MONITORINFO,
        MONITOR_DEFAULTTOPRIMARY, PS_SOLID, TRANSPARENT,
    };
    use windows::Win32::UI::Controls::{
        DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_SELECTED, ODT_MENU,
    };
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Shell::SHCreateMemStream;
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GetClientRect, GetMessageW, GetWindowLongPtrW, GetWindowRect, PostMessageW,
        PostQuitMessage, RegisterClassW, SendMessageW, SetForegroundWindow,
        SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
        GWL_EXSTYLE, HTTRANSPARENT, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, LWA_ALPHA,
        MA_NOACTIVATE, MINMAXINFO, MSG, SET_WINDOW_POS_FLAGS, SW_HIDE, SW_RESTORE,
        SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WM_ERASEBKGND, WM_EXITSIZEMOVE,
        WM_GETMINMAXINFO, WM_HOTKEY, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_NCLBUTTONDOWN,
        WM_DESTROY, WM_DRAWITEM, WM_MEASUREITEM, WM_SIZE, WNDCLASSW, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };

    use webview2_com::Microsoft::Web::WebView2::Win32::{
        CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2Controller,
        ICoreWebView2Environment, ICoreWebView2EnvironmentOptions, COREWEBVIEW2_COLOR,
        COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
    };
    use webview2_com::{
        CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
        CreateCoreWebView2EnvironmentCompletedHandler, ProcessFailedEventHandler,
        WebMessageReceivedEventHandler, WebResourceRequestedEventHandler,
    };

    /// 窗口线程内部错误：windows / webview2-com 两种错误源都收进来。
    #[derive(Debug)]
    enum HostError {
        Windows(windows::core::Error),
        WebView2(webview2_com::Error),
        Recv,
    }

    impl std::fmt::Display for HostError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                HostError::Windows(e) => write!(f, "{e}"),
                HostError::WebView2(e) => write!(f, "{e:?}"),
                HostError::Recv => write!(f, "WebView2 回调通道已关闭"),
            }
        }
    }

    impl From<windows::core::Error> for HostError {
        fn from(e: windows::core::Error) -> Self {
            HostError::Windows(e)
        }
    }

    impl From<webview2_com::Error> for HostError {
        fn from(e: webview2_com::Error) -> Self {
            HostError::WebView2(e)
        }
    }

    /// 窗口线程角色：显示窗（透明 Live2D）或独立控制台（`?mode=console`）。
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) enum HostMode {
        Display,
        Console,
    }

    /// 线程代际守卫：线程退出时收尾，但**只收自己那一代**。
    ///
    /// WebView2 崩过一次会重建窗口线程。旧线程（可能卡在消息泵里很久）退出时若照旧
    /// `PET_HWND.store(0)`，就会把新窗口的句柄抹掉 —— 之后 `notify_window` 全打空、
    /// 「打开控制台」也抬不起桌宠窗。这里靠 `PET_GEN` / `CONSOLE_GEN` 比对解决。
    struct GenGuard {
        mode: HostMode,
        gen: usize,
    }

    impl GenGuard {
        fn new(mode: HostMode, gen: usize) -> Self {
            Self { mode, gen }
        }
    }

    impl Drop for GenGuard {
        fn drop(&mut self) {
            release_webview();
            // 广播游标跟着句柄走：这一代窗口没了，游标留着只会白白挡住新窗口的消息。
            CONTROLLER.with(|c| *c.borrow_mut() = None);
            UI.with(|ui| *ui.borrow_mut() = UiState::default());
            clear_state(self.mode, self.gen);
        }
    }

    /// 把「句柄 / 打开标志」清掉（仅当代际仍是自己时）。
    pub(super) fn clear_state(mode: HostMode, gen: usize) {
        match mode {
            HostMode::Console => {
                if CONSOLE_GEN.load(Ordering::SeqCst) == gen {
                    CONSOLE_OPEN.store(false, Ordering::SeqCst);
                    CONSOLE_HWND.store(0, Ordering::SeqCst);
                }
            }
            HostMode::Display => {
                if PET_GEN.load(Ordering::SeqCst) == gen {
                    PET_OPEN.store(false, Ordering::SeqCst);
                    PET_HWND.store(0, Ordering::SeqCst);
                }
            }
        }
    }

    thread_local! {
        /// 窗口线程自己的 WebView2 状态（COM 接口都不是 Send，只能留在本线程）。
        static UI: RefCell<UiState> = RefCell::new(UiState::default());
    }

    #[derive(Default)]
    struct UiState {
        webview: Option<ICoreWebView2>,
        environment: Option<ICoreWebView2Environment>,
        config: PetConfig,
        page_ready: bool,
        /// `ProcessFailed` 回调：WebView2 要求回调活得比订阅长，这里持有到窗口结束。
        process_failed: Option<
            webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2ProcessFailedEventHandler,
        >,
        /// 正在重建中（一次崩溃只重建一次，别堆队列）。
        rebuilding: bool,
    }

    fn dpi_scale(hwnd: HWND) -> f64 {
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if dpi == 0 {
            1.0
        } else {
            dpi as f64 / 96.0
        }
    }

    /// 主屏工作区里挑一个默认位置：右下角（留 48px 边距），与常见桌宠位置一致。
    fn default_rect(cfg: &PetConfig, scale: f64) -> (i32, i32, i32, i32) {
        let w = (cfg.win_w * scale).round() as i32;
        let h = (cfg.win_h * scale).round() as i32;
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let monitor = unsafe { MonitorFromPoint(windows::Win32::Foundation::POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        let mut right = 1280;
        let mut bottom = 800;
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            right = info.rcWork.right;
            bottom = info.rcWork.bottom;
        }
        let x = (right - w - 48).max(0);
        let y = (bottom - h - 48).max(0);
        (x, y, w, h)
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // 一份 wnd_proc 服务两种窗口：显示窗（透明 Live2D）与控制台（不透明面板）。
        // 两者共用同一个类名，靠 `is_console_window(hwnd)` 分流 —— 消息号也共用，
        // 但「谁该响应」由角色决定（例如 WM_PET_DRAG 只拖显示窗）。
        let is_console = is_console_window(hwnd);
        match msg {
            // 透明窗：不要擦背景（否则会闪一块白）。控制台不透明，正常擦。
            WM_ERASEBKGND => {
                if is_console {
                    return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
                }
                LRESULT(1)
            }
            // 点桌宠不抢主窗焦点（与附件抽屉同口径）。
            // **只对显示窗**：控制台里有输入框，返回 MA_NOACTIVATE 会让用户点了
            // 文本框也打不进字（窗口永远拿不到键盘焦点）。
            WM_MOUSEACTIVATE => {
                if is_console {
                    return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
                }
                LRESULT(MA_NOACTIVATE as isize)
            }
            // 窗口尺寸变了（原生拖边 / 我们自己的 SetWindowPos）：WebView 要跟着重排，
            // 否则内容停在旧尺寸，右边和下边留黑边。
            WM_SIZE => {
                resize_webview(hwnd);
                LRESULT(0)
            }
            // 显示窗的最小 / 最大尺寸按 DPI 缩放后交给系统：没有这道，
            // 用户能把桌宠拖成一条 1px 的缝，之后再也没法用鼠标抓回来。
            WM_GETMINMAXINFO => {
                if !is_console {
                    let scale = dpi_scale(hwnd);
                    let info = lparam.0 as *mut MINMAXINFO;
                    if !info.is_null() {
                        let min_w = (PET_WIN_W_MIN * scale).round() as i32;
                        let max_w = (PET_WIN_W_MAX * scale).round() as i32;
                        let min_h = (PET_WIN_H_MIN * scale).round() as i32;
                        let max_h = (PET_WIN_H_MAX * scale).round() as i32;
                        unsafe {
                            (*info).ptMinTrackSize = POINT { x: min_w, y: min_h };
                            (*info).ptMaxTrackSize = POINT { x: max_w, y: max_h };
                        }
                        return LRESULT(0);
                    }
                }
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_NCHITTEST => {
                if is_console {
                    return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
                }
                let through = UI.with(|ui| ui.borrow().config.click_through);
                if through {
                    return LRESULT(HTTRANSPARENT as isize);
                }
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_PET_BROADCAST => {
                post_queued(hwnd, is_console);
                LRESULT(0)
            }
            WM_PET_CONSOLE_SHOW => {
                if is_console {
                    raise_foreground(hwnd);
                }
                LRESULT(0)
            }
            WM_PET_CONSOLE_CLOSE => {
                if is_console {
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                LRESULT(0)
            }
            WM_PET_CONSOLE_DRAG => {
                if is_console {
                    drag_window(hwnd);
                }
                LRESULT(0)
            }
            WM_PET_APPLY => {
                if is_console {
                    // 控制台不挂 Live2D，但它的 `/fs/<hex>` 白名单同样吃 `UI.config`：
                    // 换模型 / 导入新模型后必须重读，否则预览图 403。
                    let cfg = load_config(&exe_root());
                    UI.with(|ui| ui.borrow_mut().config = cfg.clone());
                    post_console(json!({
                        "type": "apply",
                        "config": config_with_extra_motions(&cfg),
                    }));
                } else {
                    // CMD-062 Item 2：`wparam == 1` = 刚导入过模型，要**先**把新配置
                    // 写进 `UI.config`（`/fs` 白名单据此放行），再发唯一一条带
                    // `reloadModel: true` 的 `apply`。反过来做就是新纹理全 403。
                    let root = exe_root();
                    let cfg = load_config(&root);
                    UI.with(|ui| ui.borrow_mut().config = cfg.clone());
                    if wparam.0 == 1 {
                        post_to_page(config_reload_payload(&cfg));
                    } else {
                        apply_config(hwnd, cfg);
                    }
                }
                LRESULT(0)
            }
            WM_PET_REBUILD => {
                // WebView2 崩了：清掉旧控制器，按当前模式重新挂一次 WebView2。
                rebuild_webview(hwnd, is_console);
                LRESULT(0)
            }
            WM_PET_RELOAD_HOTKEYS => {
                // 只让显示窗那张表重注册（控制台窗没有热键表）。
                if !is_console {
                    let count = reload_hotkeys();
                    post_console(json!({ "type": "hotkeys-reloaded", "count": count }));
                }
                LRESULT(0)
            }
            WM_PET_PROACTIVE_TICK => {
                // 调度线程只投这个号：抓屏在这里做（GDI + 当前会话）。
                if !is_console {
                    fire_proactive(if wparam.0 == 1 { "idle-return" } else { "switch" });
                }
                LRESULT(0)
            }
            WM_PET_CONTEXT_MENU => {
                // 原生弹出菜单必须在窗口线程里跑，而且**不能**在 WebView2 的 COM
                // 回调里直接调：`TrackPopupMenuEx` 自带消息泵，会把回调堵死。
                if !is_console {
                    let at = CONTEXT_MENU_AT
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take())
                        .map(|(x, y)| POINT { x, y });
                    show_context_menu(hwnd, at);
                }
                LRESULT(0)
            }
            WM_MEASUREITEM => measure_owner_menu(lparam.0),
            WM_DRAWITEM => draw_owner_menu(lparam.0),
            WM_PET_SHOW => {
                if !is_console {
                    // 被别的应用压住时 Form 级 ShowWindow 不会把它带到前面：
                    // SHOWNOACTIVATE（不抢焦点）+ 抬 z 序（topmost ? TOPMOST : TOP）。
                    let cfg = UI.with(|ui| ui.borrow().config.clone());
                    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
                    let insert = if cfg.topmost { HWND_TOPMOST } else { HWND_TOP };
                    let _ = unsafe {
                        SetWindowPos(
                            hwnd,
                            Some(insert),
                            0,
                            0,
                            0,
                            0,
                            SET_WINDOW_POS_FLAGS(0x0001 | 0x0002 | 0x0010), // NOSIZE|NOMOVE|NOACTIVATE
                        )
                    };
                }
                UI.with(|ui| ui.borrow_mut().config.visible = true);
                unsafe { let _ = PostMessageW(Some(hwnd), WM_PET_VISIBILITY, WPARAM(1), LPARAM(0)); }
                LRESULT(0)
            }
            WM_PET_HIDE => {
                // 藏桌宠只藏显示窗：控制台是用户自己开的工具窗，不该被一起藏掉
                // （否则「隐藏桌宠」会把正在改配置的控制台也关没了）。
                if !is_console {
                    let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
                }
                UI.with(|ui| ui.borrow_mut().config.visible = false);
                unsafe { let _ = PostMessageW(Some(hwnd), WM_PET_VISIBILITY, WPARAM(0), LPARAM(0)); }
                LRESULT(0)
            }
            WM_PET_RESET_POS => {
                let cfg = UI.with(|ui| ui.borrow().config.clone());
                let scale = dpi_scale(hwnd);
                let (x, y, w, h) = default_rect(&cfg, scale);
                let _ = unsafe {
                    SetWindowPos(
                        hwnd,
                        None,
                        x,
                        y,
                        w,
                        h,
                        SET_WINDOW_POS_FLAGS(0x0004 | 0x0010), // SWP_NOZORDER | SWP_NOACTIVATE
                    )
                };
                save_position(hwnd);
                // 位置重置会同时改尺寸（回默认 320×510）：WebView 不跟着重排
                // 就会在新窗口右下角留一块没内容的白区。
                resize_webview(hwnd);
                LRESULT(0)
            }
            WM_PET_DRAG => {
                drag_window(hwnd);
                LRESULT(0)
            }
            // 拖右下角改尺寸（CMD-035 Item 1）：页面只报相对位移，宿主改窗口，
            // 落盘由紧随其后的 WM_PET_RESIZE_END 一次做完（拖动中不写盘）。
            WM_PET_RESIZE => {
                if !is_console {
                    let (dx, dy) = RESIZE_DELTA.with(|d| {
                        let mut slot = d.borrow_mut();
                        let value = *slot;
                        *slot = (0, 0);
                        value
                    });
                    if dx != 0 || dy != 0 {
                        resize_by(hwnd, dx, dy);
                    }
                }
                LRESULT(0)
            }
            WM_PET_RESIZE_END => {
                if !is_console {
                    save_window_size(hwnd);
                    resize_webview(hwnd);
                }
                LRESULT(0)
            }
            // 8 方向原生缩放：页面报方向，这里让系统自己接管拖拽循环。
            // `WM_NCLBUTTONDOWN` + 边角码之后由 Windows 处理鼠标捕获，
            // 光标移到窗口外也不会断（这是网页自己算位移做不到的）。
            WM_PET_RESIZE_EDGE => {
                if !is_console {
                    let ht = wparam.0 as u32;
                    let known = [
                        HT_EDGE_LEFT,
                        HT_EDGE_RIGHT,
                        HT_EDGE_TOP,
                        HT_EDGE_TOPLEFT,
                        HT_EDGE_TOPRIGHT,
                        HT_EDGE_BOTTOM,
                        HT_EDGE_BOTTOMLEFT,
                        HT_EDGE_BOTTOMRIGHT,
                    ];
                    if known.contains(&ht) {
                        unsafe {
                            let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
                            let _ = SendMessageW(
                                hwnd,
                                WM_NCLBUTTONDOWN,
                                Some(WPARAM(ht as usize)),
                                Some(LPARAM(0)),
                            );
                        }
                    }
                }
                LRESULT(0)
            }
            WM_PET_VISIBILITY => {
                // 隐藏 / 显示时让页面停 / 续 WebGL 循环（看不见的桌宠不该继续吃 GPU）。
                if !is_console {
                    let visible = UI.with(|ui| ui.borrow().config.visible);
                    post_to_page(json!({ "type": "visibility", "visible": visible }));
                }
                LRESULT(0)
            }
            WM_PET_DEBUG => {
                let messages = PET_DEBUG_OUT
                    .lock()
                    .map(|mut queue| std::mem::take(&mut *queue))
                    .unwrap_or_default();
                UI.with(|ui| {
                    if let Some(webview) = &ui.borrow().webview {
                        for payload in &messages {
                            let wide = HSTRING::from(payload.as_str());
                            let _ = unsafe { webview.PostWebMessageAsJson(&wide) };
                        }
                    }
                });
                LRESULT(0)
            }
            WM_PET_ALT_RCLICK => {
                // CMD-076 Item 4：穿透态下页面收不到任何鼠标消息，Alt+右键由全局钩子
                // 旁听后在**窗口线程**里直接弹原生菜单（坐标就是钩子报的屏幕坐标）。
                // 一队列多点时只取第一条落在窗口矩形里的：连按右键不该连弹好几个菜单。
                let points = ALT_RCLICKS
                    .lock()
                    .map(|mut queue| std::mem::take(&mut *queue))
                    .unwrap_or_default();
                let mut rect = RECT::default();
                let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
                for (sx, sy) in points {
                    if sx < rect.left || sx > rect.right || sy < rect.top || sy > rect.bottom {
                        continue;
                    }
                    // 记下这一击的屏幕坐标，再走统一的 `WM_PET_CONTEXT_MENU` 消息：
                    // 菜单本体永远在窗口线程里弹（不能在钩子线程 / COM 回调里）。
                    if let Ok(mut slot) = CONTEXT_MENU_AT.lock() {
                        *slot = Some((sx, sy));
                    }
                    unsafe {
                        let _ = PostMessageW(
                            Some(hwnd),
                            WM_PET_CONTEXT_MENU,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                    break;
                }
                LRESULT(0)
            }
            WM_PET_QUIT => {
                PET_OPEN.store(false, Ordering::SeqCst);
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_EXITSIZEMOVE => {
                // 控制台的位置**不落盘**：它是一块临时工具窗，桌面宠的位置口径。
                // 显示窗拖完（位置或原生边框）就把两项都记住：只记位置的话，
                // 用户拖边改完尺寸下次开窗会跳回旧尺寸。
                if !is_console {
                    save_position(hwnd);
                    save_window_size(hwnd);
                    resize_webview(hwnd);
                }
                LRESULT(0)
            }
            WM_HOTKEY => {
                // 全局热键（CMD-055 Item 4）：只处理显示窗那张表，控制台窗不重复执行。
                if !is_console {
                    let id = wparam.0 as i32;
                    if let Some(index) = hotkey_index_of(id) {
                        let entry = hotkey_entry_at(index).unwrap_or(Value::Null);
                        let action = entry.get("action").cloned().unwrap_or(Value::Null);
                        // 开关就是闸门：一次性动作（唤起输入条 / 开控制台 / 退出）关着时
                        // 按下去什么都不做；有状态动作见下面 CMD-076 的翻转语义。
                        let armed = entry
                            .get("enabled")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        if is_one_shot_hotkey(&action) {
                            if !armed {
                                return LRESULT(0);
                            }
                            let _ = run_hotkey_host_action(&action);
                            return LRESULT(0);
                        }
                        // CMD-076 Item 3：**控制台没开也要能翻开关**。
                        //
                        // 以前 `!armed` 直接 return，于是停用状态的热键永远按不亮；
                        // 而且按下只翻内存效果态、不写盘，控制台再开时开关显示的还是旧值。
                        // 现在按一下就把这条的 `enabled` 落盘翻转，立即套上 / 撤下：
                        //   · 表情 / 参数 / 动作 / 链 → 投 `hotkey-toggle` 给显示窗；
                        //   · 穿透等窗口类动作 → `run_hotkey_host_action` 自己落地。
                        let next = !armed;
                        set_hotkey_effect(index, next);
                        let persisted = persist_hotkey_enabled(index, &entry, next);
                        if !run_hotkey_host_action(&action) {
                            post_to_page(json!({
                                "type": "hotkey-toggle",
                                "active": next,
                                "action": action,
                            }));
                        }
                        // 控制台开着就同步整表（页面只认盘上的 `enabled`，不能只发单条）。
                        if let Some(list) = persisted {
                            post_console(json!({
                                "type": "hotkeys",
                                "hotkeys": list,
                                "saved": true,
                            }));
                        }
                    }
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                // COM 控制器必须在窗口线程里显式释放，否则 msedgewebview2 进程会留下
                // （Item 5 的「零泄漏」要求两个窗口都这么做）。
                release_webview();
                forget_broadcast_cursor(hwnd.0 as isize);
                if is_console {
                    CONSOLE_OPEN.store(false, Ordering::SeqCst);
                    CONSOLE_HWND.store(0, Ordering::SeqCst);
                    // 控制台窗自带消息泵（自己的线程）：关掉它就结束那个线程。
                    PostQuitMessage(0);
                    return LRESULT(0);
                }
                PET_OPEN.store(false, Ordering::SeqCst);
                PET_HWND.store(0, Ordering::SeqCst);
                // 窗口没了必须注销全局热键：留着 id 会让下一次 `RegisterHotKey` 失败。
                unregister_hotkeys(hwnd.0 as usize);
                // CMD-062 Item 1：主动反应调度线程跟着窗口一起收（下一个 3 秒周期自己退出）。
                stop_proactive_worker();
                // 桌宠显示窗退出 = 整套桌宠退出：一起关控制台，别剩孤窗。
                close_console();
                // 进程内不得留悬挂钩子：回调是本进程的静态函数，卸载后系统打过来就崩。
                crate::mouse_hook::stop();
                push_event(json!({ "type": "closed" }));
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    /// 这个 hwnd 是不是控制台窗（控制台只有一个，比对静态句柄即可）。
    fn is_console_window(hwnd: HWND) -> bool {
        let console = CONSOLE_HWND.load(Ordering::SeqCst);
        console != 0 && hwnd.0 as isize == console
    }

    /// 把广播队列里「还没给本窗口投递过」的消息灌进本窗口的 WebView。
    fn post_queued(hwnd: HWND, is_console: bool) {
        let payloads = drain_broadcast(hwnd.0 as isize, is_console);
        if payloads.is_empty() {
            return;
        }
        UI.with(|ui| {
            let state = ui.borrow();
            let Some(webview) = &state.webview else {
                return;
            };
            for payload in payloads {
                let _ = unsafe { webview.PostWebMessageAsJson(&HSTRING::from(payload)) };
            }
        });
    }

    /// 直接往**当前窗口**的页面投一条消息（不走广播队列）。
    ///
    /// 只用于「这个窗口自己的状态」（可见性、尺寸回执），跨窗的东西仍走
    /// [`broadcast_value`]：那份有代次与队列，两个窗口各取自己那份。
    fn post_to_page(value: Value) {
        let payload = value.to_string();
        UI.with(|ui| {
            let state = ui.borrow();
            if let Some(webview) = &state.webview {
                let _ = unsafe { webview.PostWebMessageAsJson(&HSTRING::from(payload)) };
            }
        });
    }

    /// 显式释放 WebView2 控制器（`WM_DESTROY` 里调，两个窗口都调）。
    fn release_webview() {        // 先 Close 控制器再放引用：只放引用的话 WebView2 可能留一个空窗进程。
        if let Some(controller) = CONTROLLER.with(|c| c.borrow_mut().take()) {
            let _ = unsafe { controller.Close() };
        }
        UI.with(|ui| {
            let mut state = ui.borrow_mut();
            state.webview = None;
            state.environment = None;
            state.process_failed = None;
            state.page_ready = false;
        });
    }

    fn save_position(hwnd: HWND) {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
            return;
        }
        let root = exe_root();
        let mut cfg = load_config(&root);
        cfg.pos_x = Some(rect.left);
        cfg.pos_y = Some(rect.top);
        let _ = save_config(&root, &cfg);
        UI.with(|ui| ui.borrow_mut().config = cfg.clone());
        push_event(json!({ "type": "config", "config": cfg }));
    }

    fn drag_window(hwnd: HWND) {
        unsafe {
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
            let _ = SendMessageW(
                hwnd,
                WM_NCLBUTTONDOWN,
                Some(WPARAM(2)), // HTCAPTION
                Some(LPARAM(0)),
            );
        }
    }

    /// 把窗口按「逻辑像素」位移量改大 / 改小（拖右下角）。
    ///
    /// 页面给的是 CSS 像素：乘 DPI 缩放换成物理像素。宽高都要夹到
    /// [`PET_WIN_W_MIN`]..[`PET_WIN_W_MAX`] / [`PET_WIN_H_MIN`]..[`PET_WIN_H_MAX`]，
    /// 避免拖成一条缝就再也抓不住把手。
    fn resize_by(hwnd: HWND, dx: i32, dy: i32) {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
            return;
        }
        let scale = dpi_scale(hwnd);
        let min_w = (PET_WIN_W_MIN * scale).round() as i32;
        let max_w = (PET_WIN_W_MAX * scale).round() as i32;
        let min_h = (PET_WIN_H_MIN * scale).round() as i32;
        let max_h = (PET_WIN_H_MAX * scale).round() as i32;
        let want_w = (rect.right - rect.left) + ((dx as f64) * scale).round() as i32;
        let want_h = (rect.bottom - rect.top) + ((dy as f64) * scale).round() as i32;
        let width = want_w.clamp(min_w, max_w);
        let height = want_h.clamp(min_h, max_h);
        if width == rect.right - rect.left && height == rect.bottom - rect.top {
            return;
        }
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                width,
                height,
                // **不能带 SWP_NOSIZE（0x0001）**：带上它 `cx/cy` 会被整个忽略，
                // 窗口尺寸永远不变（这就是「拖右下角没反应」的根因）。
                SET_WINDOW_POS_FLAGS(0x0002 | 0x0004 | 0x0010), // NOMOVE|NOZORDER|NOACTIVATE
            )
        };
        resize_webview(hwnd);
    }

    /// 松手后把当前窗口尺寸按「逻辑像素」落进配置。
    fn save_window_size(hwnd: HWND) {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
            return;
        }
        let scale = dpi_scale(hwnd);
        let w = ((rect.right - rect.left) as f64 / scale).round();
        let h = ((rect.bottom - rect.top) as f64 / scale).round();
        if !(w.is_finite() && h.is_finite()) {
            return;
        }
        let root = exe_root();
        let mut cfg = load_config(&root);
        cfg.win_w = w.clamp(PET_WIN_W_MIN, PET_WIN_W_MAX);
        // 上下限都要夹：只 `max(min)` 会存进一个超大的高度，
        // 下次开窗 `apply_config` 直接按它摆，屏幕装不下。
        cfg.win_h = h.clamp(PET_WIN_H_MIN, PET_WIN_H_MAX);
        let _ = save_config(&root, &cfg);
        UI.with(|ui| ui.borrow_mut().config = cfg.clone());
        push_event(json!({ "type": "config", "config": cfg }));
    }

    fn apply_from_disk(hwnd: HWND) {
        let root = exe_root();
        let cfg = load_config(&root);
        apply_config(hwnd, cfg);
    }

    /// 一条 owner-draw 菜单项的绘制数据（CMD-076 Item 4）。
    ///
    /// `TrackPopupMenuEx` 是同步阻塞调用，菜单显示期间这份数据必须一直活着：调用方
    /// 用 `Vec<Box<MenuDrawItem>>` 持有，把 `&MenuDrawItem` 的地址塞进 `dwItemData`。
    struct MenuDrawItem {
        label: String,
        checked: bool,
        separator: bool,
        submenu: bool,
    }

    /// 原生菜单行高（物理像素）：随窗口 DPI 缩放，`WM_MEASUREITEM` 里读它。
    static MENU_ITEM_HEIGHT: std::sync::atomic::AtomicU32 =
        std::sync::atomic::AtomicU32::new(28);

    /// `dwItemData` → 绘制数据。指针只在 `TrackPopupMenuEx` 返回前有效。
    unsafe fn menu_draw_item(ptr: usize) -> Option<&'static MenuDrawItem> {
        if ptr == 0 {
            None
        } else {
            Some(&*(ptr as *const MenuDrawItem))
        }
    }

    fn push_menu_item(
        items: &mut Vec<Box<MenuDrawItem>>,
        label: &str,
        checked: bool,
        separator: bool,
        submenu: bool,
    ) -> usize {
        let item = Box::new(MenuDrawItem {
            label: label.to_string(),
            checked,
            separator,
            submenu,
        });
        let data = &*item as *const MenuDrawItem as usize;
        items.push(item);
        data
    }

    /// 插入一条 owner-draw 菜单项（位置追加）。
    fn insert_owner_item(
        menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
        id: usize,
        data: usize,
        popup: Option<windows::Win32::UI::WindowsAndMessaging::HMENU>,
        disabled: bool,
    ) {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetMenuItemCount, InsertMenuItemW, MIIM_DATA, MIIM_FTYPE, MIIM_ID, MIIM_STATE,
            MIIM_SUBMENU, MFS_DISABLED, MFT_OWNERDRAW, MENUITEMINFOW,
        };
        let mut info = MENUITEMINFOW::default();
        info.cbSize = std::mem::size_of::<MENUITEMINFOW>() as u32;
        info.fMask = MIIM_FTYPE | MIIM_ID | MIIM_DATA;
        info.fType = MFT_OWNERDRAW;
        info.wID = id as u32;
        info.dwItemData = data;
        if let Some(sub) = popup {
            info.fMask |= MIIM_SUBMENU;
            info.hSubMenu = sub;
        }
        if disabled {
            info.fMask |= MIIM_STATE;
            info.fState = MFS_DISABLED;
        }
        let position = unsafe { GetMenuItemCount(Some(menu)) }.max(0) as u32;
        let _ = unsafe { InsertMenuItemW(menu, position, true, &info) };
    }

    /// `WM_MEASUREITEM`：按文字宽度定菜单宽度，行高来自 [`MENU_ITEM_HEIGHT`]。
    fn measure_owner_menu(lparam: isize) -> LRESULT {
        if lparam == 0 {
            return LRESULT(0);
        }
        let mis = unsafe { &mut *(lparam as *mut MEASUREITEMSTRUCT) };
        if mis.CtlType != ODT_MENU {
            return LRESULT(0);
        }
        let Some(item) = (unsafe { menu_draw_item(mis.itemData) }) else {
            return LRESULT(0);
        };
        let line = MENU_ITEM_HEIGHT.load(Ordering::SeqCst).max(18);
        if item.separator {
            mis.itemHeight = (line / 3).max(6);
            mis.itemWidth = (line * 7).max(160);
            return LRESULT(1);
        }
        mis.itemHeight = line;
        let mut text: Vec<u16> = item.label.encode_utf16().collect();
        let mut size = SIZE::default();
        unsafe {
            let hdc = GetDC(None);
            if !hdc.is_invalid() {
                let font = GetStockObject(DEFAULT_GUI_FONT);
                let old = SelectObject(hdc, font);
                let _ = GetTextExtentPoint32W(hdc, &mut text, &mut size);
                SelectObject(hdc, old);
                let _ = ReleaseDC(None, hdc);
            }
        }
        // 左侧勾选位 28 + 右侧子菜单箭头 22 + 左右内边距。
        mis.itemWidth = (size.cx.max(0) as u32 + 62).max(line * 7);
        LRESULT(1)
    }

    /// `WM_DRAWITEM`：Lunac 深石墨配色（背景 / 悬停 / 文字 / 勾选 / 分隔线）。
    fn draw_owner_menu(lparam: isize) -> LRESULT {
        use windows::Win32::UI::WindowsAndMessaging::{GetMenuItemCount, HMENU};
        if lparam == 0 {
            return LRESULT(0);
        }
        let dis = unsafe { &*(lparam as *const DRAWITEMSTRUCT) };
        if dis.CtlType != ODT_MENU {
            return LRESULT(0);
        }
        let Some(item) = (unsafe { menu_draw_item(dis.itemData) }) else {
            return LRESULT(1);
        };
        let selected = (dis.itemState.0 & ODS_SELECTED.0) != 0;
        // #1A1B1E / #2A2D36 / #2C2E33 / #ECEEF2（COLORREF 是 0x00BBGGRR）。
        let bg: u32 = if selected { 0x0036_2D2A } else { 0x001E_1B1A };
        let border: u32 = 0x0033_2E2C;
        let text: u32 = 0x00F2_EEEC;
        let hdc = dis.hDC;
        unsafe {
            let brush = CreateSolidBrush(COLORREF(bg));
            let _ = FillRect(hdc, &dis.rcItem, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
            // 外框（#2C2E33）：菜单每一项都铺满整个菜单宽度，所以首项画上边、
            // 末项画下边、每项画左右 1px，合起来就是一圈细边框（比系统浅色描边贴合）。
            let edge = CreateSolidBrush(COLORREF(border));
            let is_first = dis.itemID == 0;
            let count = GetMenuItemCount(Some(HMENU(dis.hwndItem.0)));
            let is_last = count > 0 && dis.itemID as i32 + 1 == count;
            let left_line = RECT {
                left: dis.rcItem.left,
                top: dis.rcItem.top,
                right: dis.rcItem.left + 1,
                bottom: dis.rcItem.bottom,
            };
            let right_line = RECT {
                left: dis.rcItem.right - 1,
                top: dis.rcItem.top,
                right: dis.rcItem.right,
                bottom: dis.rcItem.bottom,
            };
            let _ = FillRect(hdc, &left_line, edge);
            let _ = FillRect(hdc, &right_line, edge);
            if is_first {
                let top_line = RECT {
                    left: dis.rcItem.left,
                    top: dis.rcItem.top,
                    right: dis.rcItem.right,
                    bottom: dis.rcItem.top + 1,
                };
                let _ = FillRect(hdc, &top_line, edge);
            }
            if is_last {
                let bottom_line = RECT {
                    left: dis.rcItem.left,
                    top: dis.rcItem.bottom - 1,
                    right: dis.rcItem.right,
                    bottom: dis.rcItem.bottom,
                };
                let _ = FillRect(hdc, &bottom_line, edge);
            }
            let _ = DeleteObject(HGDIOBJ(edge.0));
            if item.separator {
                let y = (dis.rcItem.top + dis.rcItem.bottom) / 2;
                let line = RECT {
                    left: dis.rcItem.left + 10,
                    top: y,
                    right: dis.rcItem.right - 10,
                    bottom: y + 1,
                };
                let brush = CreateSolidBrush(COLORREF(border));
                let _ = FillRect(hdc, &line, brush);
                let _ = DeleteObject(HGDIOBJ(brush.0));
                return LRESULT(1);
            }
            let _ = SetBkMode(hdc, TRANSPARENT);
            let _ = SetTextColor(hdc, COLORREF(text));
            let font = GetStockObject(DEFAULT_GUI_FONT);
            let old = SelectObject(hdc, font);
            let mid = (dis.rcItem.top + dis.rcItem.bottom) / 2;
            if item.checked {
                // 勾选：两段折线（不用 emoji / 字体符号，GDI 自己画）。
                let pen = CreatePen(PS_SOLID, 2, COLORREF(text));
                let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
                let left = dis.rcItem.left + 10;
                let _ = MoveToEx(hdc, left, mid, None);
                let _ = LineTo(hdc, left + 3, mid + 3);
                let _ = LineTo(hdc, left + 8, mid - 4);
                SelectObject(hdc, old_pen);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
            let mut text_rect = RECT {
                left: dis.rcItem.left + 28,
                top: dis.rcItem.top,
                right: dis.rcItem.right - 20,
                bottom: dis.rcItem.bottom,
            };
            let mut label: Vec<u16> = item.label.encode_utf16().collect();
            let _ = DrawTextW(
                hdc,
                &mut label,
                &mut text_rect,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            if item.submenu {
                let pen = CreatePen(PS_SOLID, 1, COLORREF(text));
                let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
                let x = dis.rcItem.right - 12;
                let _ = MoveToEx(hdc, x - 4, mid - 4, None);
                let _ = LineTo(hdc, x, mid);
                let _ = LineTo(hdc, x - 4, mid + 4);
                SelectObject(hdc, old_pen);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
            SelectObject(hdc, old);
        }
        LRESULT(1)
    }

    /// 原生右键菜单（CMD-062 Item 4；CMD-076 Item 4 升级为 Lunac 深色 owner-draw）。
    ///
    /// 之前在 WebView 里画 HTML 菜单：桌宠窗只有 300×500 出头，菜单贴边时整块落到
    /// 窗外被裁掉，用户既点不到也看不出它去哪了。原生菜单由系统负责贴边翻转，
    /// 而且天然画在窗口之外；`MFT_OWNERDRAW` 让我们完全接管配色（系统浅色菜单在
    /// 深石墨桌宠旁边很突兀）。
    ///
    /// 直接 `PostMessageW(hwnd, WM_NULL)` 收尾：`TrackPopupMenuEx` 会留下一条未
    /// 处理的消息，不补这一下 WebView2 之后的输入会像「卡了一下」。
    fn show_context_menu(hwnd: HWND, at: Option<POINT>) {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreatePopupMenu, DestroyMenu, GetCursorPos, PostMessageW, SetMenuInfo,
            TrackPopupMenuEx, MENUINFO, MIM_APPLYTOSUBMENUS, MIM_BACKGROUND, TPM_LEFTALIGN,
            TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN, WM_NULL,
        };
        // 菜单项 id：与 v1 无关，只是本函数内部的编号。
        const ID_CONSOLE: usize = 1;
        const ID_TOPMOST: usize = 2;
        const ID_THROUGH: usize = 3;
        const ID_RESET_SHAPE: usize = 4;
        const ID_RESET_POS: usize = 5;
        const ID_PROACTIVE: usize = 6;
        const ID_RELOAD: usize = 7;
        const ID_CHANGE: usize = 8;
        const ID_QUIT: usize = 9;

        let cfg = UI.with(|ui| ui.borrow().config.clone());
        let mut keep: Vec<Box<MenuDrawItem>> = Vec::new();
        MENU_ITEM_HEIGHT.store(
            (28.0 * dpi_scale(hwnd)).round().clamp(24.0, 64.0) as u32,
            Ordering::SeqCst,
        );
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let Ok(sub) = CreatePopupMenu() else {
                let _ = DestroyMenu(menu);
                return;
            };
            // 子菜单：置顶 / 穿透 / 两个重置。
            let data = push_menu_item(&mut keep, "置顶", cfg.topmost, false, false);
            insert_owner_item(sub, ID_TOPMOST, data, None, false);
            let data = push_menu_item(&mut keep, "穿透", cfg.click_through, false, false);
            insert_owner_item(sub, ID_THROUGH, data, None, false);
            let data = push_menu_item(&mut keep, "重置模型大小", false, false, false);
            insert_owner_item(sub, ID_RESET_SHAPE, data, None, false);
            let data = push_menu_item(&mut keep, "重置视窗位置", false, false, false);
            insert_owner_item(sub, ID_RESET_POS, data, None, false);

            // 顶层：打开控制台 / 调整模型 / 主动反应 / 刷新模型 / 更换形象 / 关闭桌宠。
            let data = push_menu_item(&mut keep, "打开控制台", false, false, false);
            insert_owner_item(menu, ID_CONSOLE, data, None, false);
            let data = push_menu_item(&mut keep, "调整模型", false, false, true);
            insert_owner_item(menu, 0, data, Some(sub), false);
            let data = push_menu_item(&mut keep, "主动反应", false, false, false);
            insert_owner_item(menu, ID_PROACTIVE, data, None, false);
            let data = push_menu_item(&mut keep, "", false, true, false);
            insert_owner_item(menu, 0, data, None, true);
            let data = push_menu_item(&mut keep, "刷新模型", false, false, false);
            insert_owner_item(menu, ID_RELOAD, data, None, false);
            let data = push_menu_item(&mut keep, "更换形象", false, false, false);
            insert_owner_item(menu, ID_CHANGE, data, None, false);
            let data = push_menu_item(&mut keep, "", false, true, false);
            insert_owner_item(menu, 0, data, None, true);
            let data = push_menu_item(&mut keep, "关闭桌宠", false, false, false);
            insert_owner_item(menu, ID_QUIT, data, None, false);

            // 菜单边距 / 子菜单底色也吃掉（否则 owner-draw 之外会露出一圈系统白边）。
            let bg_brush = CreateSolidBrush(COLORREF(0x001E_1B1A));
            let mut info = MENUINFO::default();
            info.cbSize = std::mem::size_of::<MENUINFO>() as u32;
            info.fMask = MIM_BACKGROUND | MIM_APPLYTOSUBMENUS;
            info.hbrBack = bg_brush;
            let _ = SetMenuInfo(menu, &info);
            let _ = SetMenuInfo(sub, &info);

            let mut point = at.unwrap_or_default();
            if at.is_none() {
                let _ = GetCursorPos(&mut point);
            }
            let command = TrackPopupMenuEx(
                menu,
                (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_TOPALIGN).0,
                point.x,
                point.y,
                hwnd,
                None,
            )
            .0 as usize;
            let _ = DestroyMenu(menu);
            let _ = DeleteObject(HGDIOBJ(bg_brush.0));
            // 见函数头：排掉 `TrackPopupMenuEx` 留下的那条空消息。
            let _ = PostMessageW(
                Some(hwnd),
                WM_NULL,
                windows::Win32::Foundation::WPARAM(0),
                windows::Win32::Foundation::LPARAM(0),
            );

            match command {
                0 => {}
                ID_CONSOLE => {
                    let _ = open_console();
                }
                ID_TOPMOST => {
                    let _ = set_topmost(!cfg.topmost);
                }
                ID_THROUGH => {
                    // CMD-076 Item 4：开启前必须确认（关闭不需要）。
                    if !cfg.click_through && !confirm_click_through() {
                        return;
                    }
                    let _ = set_click_through(!cfg.click_through);
                }
                ID_RESET_SHAPE => {
                    // CMD-062 Item 4：与页面 `reset-shape` 完全同一条落盘路径
                    // （scale / offset / rotation 回默认，两个窗口都套用）。
                    reset_shape_now();
                }
                ID_RESET_POS => {
                    let _ = reset_position();
                }
                ID_PROACTIVE => {
                    // 手动「主动反应」：与调度线程走同一条链路（抓屏 + 事件）。
                    mark_proactive_interaction();
                    fire_proactive("manual");
                    // 立即反馈：AI 还在路上时先让气泡动一下，别让用户以为点了没反应。
                    push_event(json!({ "type": "pet-proactive-now" }));
                }
                ID_RELOAD => {
                    // 让显示窗强制重挂当前模型（页面用 `force=true` 绕过短路）。
                    post_to_page(json!({ "type": "reload-model" }));
                }
                ID_CHANGE => {
                    CONSOLE_FOCUS_MODEL.store(true, Ordering::SeqCst);
                    let _ = open_console();
                    post_console(json!({ "type": "focus-model" }));
                }
                ID_QUIT => {
                    let _ = quit();
                }
                _ => {}
            }
        }
    }

    /// 重建 WebView2（`WM_PET_REBUILD`）。
    ///
    /// 只重建「页面这一层」，窗口本身、位置、样式都留着 —— 用户看到的是形象闪一下
    /// 再回来，而不是桌宠整个消失。重建失败就把错误抛给宿主状态（`state.error`）。
    fn rebuild_webview(hwnd: HWND, is_console: bool) {
        if UI.with(|ui| ui.borrow().rebuilding) {
            return;
        }
        UI.with(|ui| ui.borrow_mut().rebuilding = true);
        crate::log::info(if is_console {
            "[lunac-pet] 重建控制台 WebView2"
        } else {
            "[lunac-pet] 重建显示窗 WebView2"
        });
        release_webview();
        let page_url = if is_console { CONSOLE_PAGE_URL } else { HOST_PAGE_URL };
        let result = install_webview(hwnd, page_url);
        UI.with(|ui| ui.borrow_mut().rebuilding = false);
        match result {
            Ok(()) => {
                if is_console {
                    request_console_state();
                } else {
                    // 白名单 / 形象参数都得立刻重新套一遍（`UI.config` 已被释放清空）。
                    apply_from_disk(hwnd);
                    push_event(json!({ "type": "ready" }));
                }
            }
            Err(e) => {
                crate::log::error(format!("[lunac-pet] WebView2 重建失败：{e}"));
                set_error(format!("桌宠页面重建失败：{e}"));
            }
        }
    }

    fn apply_config(hwnd: HWND, cfg: PetConfig) {
        let scale = dpi_scale(hwnd);
        let w = (cfg.win_w * scale).round() as i32;
        let h = (cfg.win_h * scale).round() as i32;
        let (x, y) = match (cfg.pos_x, cfg.pos_y) {
            (Some(px), Some(py)) => (px, py),
            _ => {
                let d = default_rect(&cfg, scale);
                (d.0, d.1)
            }
        };
        let top_insert = if cfg.topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(top_insert),
                x,
                y,
                w,
                h,
                SET_WINDOW_POS_FLAGS(0x0010), // SWP_NOACTIVATE（z 序由 hWndInsertAfter 决定）
            );
        }
        set_click_through_style(hwnd, cfg.click_through);
        // 穿透态下页面收不到鼠标消息 ⇒ Alt+右键只能靠全局钩子旁听（v1 同口径：
        // 两个开关同进同退；非穿透态保持关闭，幂等）。
        crate::mouse_hook::watch(cfg.click_through);
        if cfg.visible {
            let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        } else {
            let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
        }
        resize_webview(hwnd);
        UI.with(|ui| {
            let mut state = ui.borrow_mut();
            state.config = cfg.clone();
            if let Some(webview) = &state.webview {
                let payload = config_payload(&cfg);
                let wide = HSTRING::from(payload);
                let _ = unsafe { webview.PostWebMessageAsJson(&wide) };
            }
        });
    }

    /// 把窗口抬到最前（控制台用）。
    ///
    /// 三步缺一不可：`SW_RESTORE`（最小化时也要恢复）、抬 z 序、`SetForegroundWindow`
    /// （真正拿到焦点）。跨进程调用前调用方还得先 `AllowSetForegroundWindow(ASFW_ANY)`。
    fn raise_foreground(hwnd: HWND) {
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            // 置顶再取消置顶 = 「插到最上层但不改样式」的常规做法。
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SET_WINDOW_POS_FLAGS(0x0001 | 0x0002), // SWP_NOSIZE | SWP_NOMOVE
            );
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_NOTOPMOST),
                0,
                0,
                0,
                0,
                SET_WINDOW_POS_FLAGS(0x0001 | 0x0002),
            );
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = UpdateWindow(hwnd);
        }
    }

    fn set_click_through_style(hwnd: HWND, on: bool) {
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let mut next = WINDOW_EX_STYLE(ex as u32);
            if on {
                next |= WS_EX_TRANSPARENT | WS_EX_LAYERED;
            } else {
                next &= !(WS_EX_TRANSPARENT | WS_EX_LAYERED);
            }
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next.0 as isize);
            if on {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            }
        }
    }

    fn resize_webview(hwnd: HWND) {
        let mut client = RECT::default();
        if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
            return;
        }
        UI.with(|ui| {
            let state = ui.borrow();
            if let Some(env) = &state.environment {
                let _ = env; // 环境只用于创建响应；这里只调控制器。
            }
            if let Some(webview) = &state.webview {
                // 控制器随 webview 一起取（见 UiState::controller）。
                let _ = webview;
            }
        });
        if let Some(controller) = CONTROLLER.with(|c| c.borrow().clone()) {
            let _ = unsafe {
                controller.SetBounds(RECT {
                    left: 0,
                    top: 0,
                    right: client.right,
                    bottom: client.bottom,
                })
            };
        }
    }

    thread_local! {
        static CONTROLLER: RefCell<Option<ICoreWebView2Controller>> = const { RefCell::new(None) };
    }

    /// 自定义源：`https://lunac.pet/...`。
    fn serve(uri: &str, cfg: &PetConfig) -> (u16, &'static str, Vec<u8>) {
        let path = uri
            .strip_prefix(HOST_ORIGIN)
            .unwrap_or(uri)
            .split(['?', '#'])
            .next()
            .unwrap_or("");
        if path == "/host.html" || path == "/" || path.is_empty() {
            return (200, "text/html; charset=utf-8", HOST_HTML.as_bytes().to_vec());
        }
        if let Some(rest) = path.strip_prefix("/engine/") {
            let engine_dir = crate::paths::plugin_asset(&exe_root(), "pet", "engine");
            // P0-1：路径越界（`..` / 绝对路径 / 盘符 / UNC）一律 403，不落到读文件。
            // 「文件不存在」必须是 404 且 body 点名 `<exe>\plugins\pet\engine\<rest>`：
            // 引擎没装时用户看到的应是「缺哪个文件」，不是一句会被误读成「被拦截」的 403。
            let file = match safe_engine_asset(&engine_dir, rest) {
                Ok(file) => file,
                Err(EngineAssetError::Traversal) => {
                    return (403, "text/plain; charset=utf-8", b"forbidden".to_vec())
                }
                Err(EngineAssetError::Missing) => {
                    let hint = engine_dir.join(rest).to_string_lossy().to_string();
                    let body = format!(
                        "engine asset not found: plugins/pet/engine/{rest} (expected at {hint})"
                    );
                    return (404, "text/plain; charset=utf-8", body.into_bytes());
                }
            };
            return match std::fs::read(&file) {
                Ok(bytes) => (200, mime_of(&file), bytes),
                Err(_) => {
                    let body =
                        format!("engine asset not found: plugins/pet/engine/{rest} (read failed)");
                    (404, "text/plain; charset=utf-8", body.into_bytes())
                }
            };
        }
        if let Some(hex) = path.strip_prefix("/fs/") {
            let Some(file) = decode_fs_path(hex) else {
                return (403, "text/plain; charset=utf-8", b"forbidden".to_vec());
            };
            if !path_allowed(cfg, &file) {
                return (403, "text/plain; charset=utf-8", b"forbidden".to_vec());
            }
            return match std::fs::read(&file) {
                Ok(bytes) => {
                    // `.exp3.json` 要补一层小写别名，否则**热键的分层表情永远不生效**。
                    //
                    // 引擎里有两条读表情参数的路径，字段大小写不一致：
                    //   · 真正的表达式解析读 `Parameters[].Id / Value / Blend`（Live2D 库原文）；
                    //   · 热键 / 叠加层走 `setExpressionLayer`，那条路读 `id / value / blend`。
                    // 页面把 exp3 原文（大写）直接交给 `setExpressionLayer`，于是每一条都
                    // 取到 `undefined` 而被 `continue` 跳过 —— 开关翻了、状态也存了，
                    // 模型一动不动。这里给每个参数**追加**小写别名（大写原样保留，
                    // 库那边照常读），两条路径就都能读到。
                    let body = normalize_exp3_parameter_keys(&file, bytes);
                    (200, mime_of(&file), body)
                }
                Err(_) => (404, "text/plain; charset=utf-8", b"not found".to_vec()),
            };
        }
        (404, "text/plain; charset=utf-8", b"not found".to_vec())
    }

    fn install_webview(hwnd: HWND, page_url: &str) -> Result<(), HostError> {
        let udf = crate::paths::webview2_cache_dir(&exe_root()).join("pet");
        let _ = std::fs::create_dir_all(&udf);

        let environment = {
            let (tx, rx) = std::sync::mpsc::channel();
            let options: ICoreWebView2EnvironmentOptions =
                CoreWebView2EnvironmentOptions::default().into();
            CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
                Box::new(move |handler| unsafe {
                    CreateCoreWebView2EnvironmentWithOptions(
                        PCWSTR::null(),
                        &HSTRING::from(udf.to_string_lossy().to_string()),
                        &options,
                        &handler,
                    )
                    .map_err(webview2_com::Error::WindowsError)
                }),
                Box::new(move |error, env| {
                    error?;
                    // COM 回调里**绝不** panic：`expect` 跨 ABI 展开就是未定义行为。
                    // 对端可能已经放弃等待（`rx` 已 drop），丢弃发送失败是正常结局。
                    let _ = tx.send(env.ok_or_else(|| windows::core::Error::from(E_POINTER)));
                    Ok(())
                }),
            )?;
            rx.recv().map_err(|_| HostError::Recv)??
        };

        // 资源处理器 / 状态缓存都要用 environment；控制器闭包会 move 掉它，先克隆两份。
        let env_for_state = environment.clone();
        let env_for_handler = environment.clone();
        let controller = {
            let (tx, rx) = std::sync::mpsc::channel();
            CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
                Box::new(move |handler| unsafe {
                    environment
                        .CreateCoreWebView2Controller(hwnd, &handler)
                        .map_err(webview2_com::Error::WindowsError)
                }),
                Box::new(move |error, controller| {
                    error?;
                    // 同 environment 回调：COM 回调跨 ABI，任何 panic 都是 UB。
                    let _ = tx.send(controller.ok_or_else(|| windows::core::Error::from(E_POINTER)));
                    Ok(())
                }),
            )?;
            rx.recv().map_err(|_| HostError::Recv)??
        };

        let webview = unsafe { controller.CoreWebView2()? };
        let mut client = RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut client) };
        unsafe {
            // 透明背景只在显示窗需要；控制台是不透明面板，给它 alpha=0 会看见桌面透过来。
            if !is_console_window(hwnd) {
                let controller2: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller2 =
                    controller.cast()?;
                controller2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                    R: 0,
                    G: 0,
                    B: 0,
                    A: 0,
                })?;
            }
            controller.SetBounds(RECT {
                left: 0,
                top: 0,
                right: client.right,
                bottom: client.bottom,
            })?;
            controller.SetIsVisible(true)?;
            let settings = webview.Settings()?;
            settings.SetAreDefaultContextMenusEnabled(false)?;
            settings.SetAreDevToolsEnabled(false)?;
            settings.SetIsStatusBarEnabled(false)?;
        }

        // 自定义源（host 页 + 引擎 + 用户形象）。
        {
            let handler = WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = args {
                    if let Ok(request) = unsafe { args.Request() } {
                        let mut raw_uri = windows::core::PWSTR::null();
                        if unsafe { request.Uri(&mut raw_uri) }.is_ok() {
                            let uri = webview2_com::CoTaskMemPWSTR::from(raw_uri).to_string();
                            let cfg = UI.with(|ui| ui.borrow().config.clone());
                            let (status, mime, bytes) = serve(&uri, &cfg);
                            let headers = HSTRING::from(format!(
                                "Content-Type: {mime}\r\nCache-Control: no-store\r\n"
                            ));
                            let stream = unsafe { SHCreateMemStream(Some(&bytes)) };
                            if let Ok(response) = unsafe {
                                env_for_handler.CreateWebResourceResponse(
                                    stream.as_ref(),
                                    status as i32,
                                    &HSTRING::from(if status == 200 { "OK" } else { "Error" }),
                                    &headers,
                                )
                            } {
                                let _ = unsafe { args.SetResponse(&response) };
                            }
                        }
                    }
                }
                Ok(())
            }));
            let mut token = 0;
            unsafe {
                webview.AddWebResourceRequestedFilter(
                    &HSTRING::from(format!("{HOST_ORIGIN}/*")),
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                )?;
                webview.add_WebResourceRequested(&handler, &mut token)?;
            }
        }

        // 页面消息：拖动 / 缩放 / 右键菜单 / 就绪。
        {
            let handler = WebMessageReceivedEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = args {
                    let mut raw = windows::core::PWSTR::null();
                    if unsafe { args.WebMessageAsJson(&mut raw) }.is_ok() {
                        let message = webview2_com::CoTaskMemPWSTR::from(raw).to_string();
                        if let Ok(value) = serde_json::from_str::<Value>(&message) {
                            handle_page_message(hwnd, &value);
                        }
                    }
                }
                Ok(())
            }));
            let mut token = 0;
            unsafe { webview.add_WebMessageReceived(&handler, &mut token)? };
        }

        // 渲染进程崩了（GPU / 内存爆掉 / 驱动重置）：WebView2 只剩一块白窗，
        // 用户看到的是「桌宠消失」或「控制台空白」。这里**就地重建**：
        //   1. 把当前窗口重新 `PostMessageW(WM_PET_REBUILD)` 给自己 —— 重建必须在
        //      消息泵线程上做，回调里直接重建会踩 WebView2 重入；
        //   2. 标一个 `rebuilding` 防止一次崩溃触发 N 次重建。
        {
            let hwnd_raw = hwnd.0 as isize;
            let handler = ProcessFailedEventHandler::create(Box::new(move |_sender, args| {
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND(0);
                let kind = match args {
                    Some(args) => unsafe {
                        let _ = args.ProcessFailedKind(&mut kind);
                        kind.0
                    },
                    None => -1,
                };
                crate::log::warn(format!(
                    "[lunac-pet] WebView2 渲染进程失败（ProcessFailedKind={kind}），准备重建窗口内容"
                ));
                // COM 回调里不能 panic，也不能碰 UI 借用：只投一个消息出去。
                unsafe {
                    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
                    let _ = PostMessageW(
                        Some(HWND(hwnd_raw as *mut std::ffi::c_void)),
                        WM_PET_REBUILD,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
                Ok(())
            }));
            let mut token = 0;
            unsafe { webview.add_ProcessFailed(&handler, &mut token)? };
            // 回调必须活得和 webview 一样久：塞进 UI 状态里持有。
            UI.with(|ui| ui.borrow_mut().process_failed = Some(handler));
        }

        CONTROLLER.with(|c| *c.borrow_mut() = Some(controller.clone()));
        UI.with(|ui| {
            let mut state = ui.borrow_mut();
            state.webview = Some(webview.clone());
            state.environment = Some(env_for_state.clone());
        });

        unsafe {
            webview.Navigate(&HSTRING::from(page_url))?;
        }
        Ok(())
    }

    /// 页面的全部消息入口：控制台专属的先分流，其余走显示窗那套。
    fn handle_page_message(hwnd: HWND, msg: &Value) {
        let kind = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if handle_console_message(hwnd, kind, msg) {
            return;
        }
        handle_display_message(hwnd, kind, msg);
    }

    /// 控制台页签的消息：返回 `true` 表示「这条已经处理完，不用再看显示窗分支」。
    fn handle_console_message(hwnd: HWND, kind: &str, msg: &Value) -> bool {
        let _ = hwnd;
        match kind {
            "console-ready" => {
                request_console_state();
                true
            }
            "set-config" => {
                // 控制台改配置：patch 走与 `apply` 相同的合并口径（越界夹紧、未知键保留），
                // 然后广播 `apply` —— 两个窗口看到的是同一份状态。
                let patch = msg.get("patch").cloned().unwrap_or(Value::Null);
                let _ = apply_json(&patch.to_string());
                true
            }
            "reset-pos" => {
                let _ = reset_position();
                true
            }
            "close-console" => {
                close_console();
                true
            }
            "console-drag" => {
                drag_window(hwnd);
                true
            }
            "list-dir" => {
                // 应用内选择器：列目录是阻塞 I/O，丢给独立线程，别卡住窗口线程的
                // 消息泵（否则列盘符期间桌宠自己会僵住）。
                let path = msg
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                std::thread::spawn(move || {
                    let listing: Value =
                        serde_json::from_str(&list_dir_json(&path)).unwrap_or(Value::Null);
                    post_console(listing);
                });
                true
            }
            "import-model-dir" => {
                let dir = msg.get("dir").and_then(Value::as_str).unwrap_or("").to_string();
                std::thread::spawn(move || {
                    let result: Value =
                        serde_json::from_str(&import_model_folder(&dir)).unwrap_or(Value::Null);
                    let payload = json!({
                        "type": "imported",
                        "ok": result.get("ok").cloned().unwrap_or(Value::Bool(false)),
                        "model": result.get("model").cloned().unwrap_or(Value::Null),
                        "error": result.get("error").cloned().unwrap_or(Value::Null),
                        "count": result.get("count").cloned().unwrap_or(Value::Null),
                    });
                    post_console(payload);
                    post_console(builtin_console_state());
                });
                true
            }
            "hotkeys-save" => {
                let hotkeys = normalize_hotkeys(msg.get("hotkeys"));
                let root = exe_root();
                let cfg = load_config(&root);
                let (hotkeys, saved) = match pet_model_dir(&cfg.model) {
                    Ok(dir) => {
                        // 整表保存**不许顺带改开关**：录键位 / 改动作类型 / 删条目都走这条路，
                        // `enabled` 一律以盘上那条为准（开关只能由 `hotkeys-set-enabled` 改）。
                        let merged = merge_enabled_from_disk(&dir, hotkeys);
                        let ok = persist_hotkeys(&dir, &merged).is_ok();
                        (merged, ok)
                    }
                    Err(_) => (hotkeys, false),
                };
                // 存完立刻重注册：不重注册的话新录的热键要重启桌宠才生效。
                // CMD-060 Item 1：**必须投消息**给显示窗线程去注册 ——
                // `RegisterHotKey` 是线程级的，在这里（控制台 / 页面线程）调等于白调。
                // 重注册会把内存效果态重置成盘上的开关，所以它必须在盘已写完之后再发。
                if saved {
                    notify_window(WM_PET_RELOAD_HOTKEYS, 0);
                }
                post_console(json!({ "type": "hotkeys", "hotkeys": hotkeys, "saved": saved }));
                true
            }
            // 热键：单条开关（用户 2026-12-01）。页面只发这一条要改的条目，
            // 宿主「读盘 → 改那一条 → 写盘」—— 开关之间不可能再互相覆盖。
            "hotkeys-set-enabled" => {
                let root = exe_root();
                let cfg = load_config(&root);
                let id = msg.get("id").and_then(Value::as_str).unwrap_or("");
                let keys = msg.get("keys").and_then(Value::as_str).unwrap_or("");
                let name = msg.get("name").and_then(Value::as_str).unwrap_or("");
                let active = msg.get("enabled") == Some(&Value::Bool(true));
                let result = match pet_model_dir(&cfg.model) {
                    Ok(dir) => set_hotkey_enabled(&dir, id, keys, name, active),
                    Err(e) => Err(e),
                };
                match result {
                    Ok(list) => {
                        // 效果跟着开关走：开 = 立刻套上，关 = 撤回它留下的状态。
                        broadcast_value(json!({
                            "type": "hotkey-toggle",
                            "active": active,
                            "action": msg.get("action").cloned().unwrap_or(Value::Null),
                        }));
                        post_console(json!({ "type": "hotkeys", "hotkeys": list, "saved": true }));
                    }
                    Err(error) => {
                        post_console(json!({ "type": "hotkeys", "saved": false, "error": error }));
                    }
                }
                true
            }
            // 热键：整表开关（用户 2026-12-01：导入进来的热键默认关，老数据也要能一次归零）。
            "hotkeys-set-all" => {
                let root = exe_root();
                let cfg = load_config(&root);
                let active = msg.get("enabled") == Some(&Value::Bool(true));
                let result = match pet_model_dir(&cfg.model) {
                    Ok(dir) => set_all_hotkeys_enabled(&dir, active),
                    Err(e) => Err(e),
                };
                match result {
                    Ok(list) => {
                        // 整表重注册：开关变了，效果基线也得跟着回到新值。
                        notify_window(WM_PET_RELOAD_HOTKEYS, 0);
                        post_console(json!({
                            "type": "hotkeys",
                            "hotkeys": list,
                            "saved": true,
                            "allOff": !active,
                        }));
                    }
                    Err(error) => {
                        post_console(json!({ "type": "hotkeys", "saved": false, "error": error }));
                    }
                }
                true
            }
            "motions-play" => {
                let index = msg.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
                let loop_play = msg.get("loop").and_then(Value::as_bool).unwrap_or(false);
                let duration = msg.get("durationMs").and_then(Value::as_f64).unwrap_or(2600.0);
                let payload = json!({ "type": "motion", "index": index, "loop": loop_play,
                    "durationMs": duration });
                broadcast_value(payload);
                true
            }
            // 恢复 lunac_* 默认动作（CMD-035）：只重建「我们自己的」那批动作文件，
            // 作者自带的动作一个都不碰。
            "motions-reset" => {
                let root = exe_root();
                let cfg = load_config(&root);
                let restored = match pet_model_dir(&cfg.model) {
                    Ok(dir) => {
                        let target = dir.join(PET_SIDE_DIR).join(PET_MOTIONS_SUBDIR);
                        match std::fs::create_dir_all(&target) {
                            Ok(()) => {
                                let mut ok = 0usize;
                                for (name, ids) in DEFAULT_LUNAC_MOTIONS {
                                    let path = target.join(name);
                                    if path.exists() {
                                        ok += 1;
                                        continue;
                                    }
                                    let curves: Vec<Value> = ids
                                        .iter()
                                        .map(|id| {
                                            json!({
                                                "Target": "Parameter",
                                                "Id": id,
                                                // 线性段：类型 0.0 + `[t0, v0, t1, v1]`。
                                                // 从 0 秒 0 值抬到 1 秒 1 值，再回落到
                                                // 2 秒 0 值 —— 一个看得见的点头动作。
                                                "Segments": [0.0, 0.0, 0.0, 1.0, 1.0,
                                                             2.0, 0.0],
                                            })
                                        })
                                        .collect();
                                    let template = json!({
                                        "Version": 3,
                                        "Meta": {
                                            "Duration": 2.0,
                                            "Fps": 30.0,
                                            "Loop": false,
                                            "CurveCount": curves.len(),
                                            "TotalSegmentCount": curves.len() * 2,
                                            "TotalPointCount": curves.len() * 3,
                                            "UserDataCount": 0,
                                            "TotalUserDataSize": 0,
                                        },
                                        "Curves": curves,
                                    });
                                    if std::fs::write(&path, template.to_string()).is_ok() {
                                        ok += 1;
                                    }
                                }
                                ok > 0
                            }
                            Err(_) => false,
                        }
                    }
                    Err(_) => false,
                };
                if restored {
                    broadcast_value(config_reload_payload(&cfg));
                }
                post_console(json!({ "type": "motions", "files": {
                    "ok": restored, "restored": restored } }));
                post_console(builtin_console_state());
                true
            }
            // 打字速度（气泡逐字数率，v1 的 `speechRate`）：写配置 + 立刻应用到显示窗。
            "speech-rate" => {
                let value = msg.get("value").and_then(Value::as_f64).unwrap_or(2.0);
                let root = exe_root();
                let mut cfg = load_config(&root);
                cfg.extra.insert(
                    "speechRate".into(),
                    json!(value.clamp(1.0, 4.0)),
                );
                let _ = save_config(&root, &cfg);
                broadcast_value(json!({ "type": "apply",
                    "config": config_with_extra_motions(&cfg) }));
                true
            }
            // 热键页的「试一下」：与真按热键**同一条**执行路径。
            //
            // 控制台只是入口：它拿到的 `entry` 里带 `action`，真正要动引擎的是显示窗，
            // 所以这里统一转成 `hotkey-toggle`（`active: true` = 立刻套上）。
            "hotkey-run" => {
                let action = msg
                    .get("entry")
                    .and_then(|entry| entry.get("action"))
                    .cloned()
                    .or_else(|| msg.get("action").cloned())
                    .unwrap_or(Value::Null);
                if !run_hotkey_host_action(&action) {
                    // **必须广播，不能 `post_to_page`**：`post_to_page` 投的是当前窗口
                    // 自己的 WebView（`UI` 是线程局部的），而这条消息来自**控制台**线程
                    // —— 那样投回去等于把消息还给了控制台，控制台又不挂引擎，
                    // 「试一下」永远没反应。显示窗才是执行方。
                    broadcast_value(json!({ "type": "hotkey-toggle", "active": true, "action": action }));
                }
                true
            }
            "motions-stop" => {
                broadcast_value(json!({ "type": "motion-stop" }));
                true
            }
            "motions-delete" => {
                let name = msg.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                let root = exe_root();
                let cfg = load_config(&root);
                let removed = match pet_model_dir(&cfg.model) {
                    Ok(dir) => {
                        // 名字里带分隔符 / `..` 一律拒掉（页面是可信的，但这个口子
                        // 不该能删别处文件）。
                        let safe = !name.is_empty()
                            && !name.contains(['/', '\\'])
                            && !name.contains("..")
                            && name.to_ascii_lowercase().ends_with(".motion3.json");
                        if !safe {
                            false
                        } else {
                            // **两个位置都找**（CMD-035）：`lunac-live2d/motions/<名字>` 是
                            // 「新建动作」和自建动作的落点，模型根是作者自带的落点。
                            // 只查模型根的话，用户刚新建的动作点「删除」会没反应。
                            let mut removed = false;
                            for target in [
                                dir.join(PET_SIDE_DIR).join(PET_MOTIONS_SUBDIR).join(&name),
                                dir.join(&name),
                            ] {
                                if target.is_file() && target.starts_with(&dir)
                                    && std::fs::remove_file(&target).is_ok() {
                                        removed = true;
                                    }
                            }
                            removed
                        }
                    }
                    Err(_) => false,
                };
                if removed {
                    broadcast_value(config_reload_payload(&cfg));
                }
                post_console(json!({ "type": "motion-deleted", "ok": removed, "name": name }));
                true
            }
            "chains-play" => {
                let root = exe_root();
                let cfg = load_config(&root);
                let chains = match pet_model_dir(&cfg.model) {
                    Ok(dir) => read_chains(&dir),
                    Err(_) => Vec::new(),
                };
                let index = msg.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let loop_play = msg.get("loop").and_then(Value::as_bool).unwrap_or(false);
                if let Some(chain) = chains.get(index) {
                    broadcast_value(json!({ "type": "chain", "chain": chain, "loop": loop_play }));
                }
                true
            }
            "chains-stop" => {
                broadcast_value(json!({ "type": "chain-stop" }));
                true
            }
            "proactive-set" => {
                let root = exe_root();
                let mut cfg = load_config(&root);
                let patch = msg.get("patch").cloned().unwrap_or(Value::Null);
                let current = cfg
                    .extra
                    .get("proactive")
                    .cloned()
                    .unwrap_or(Value::Null);
                let merged = normalize_proactive(Some(&current), Some(&patch));
                cfg.extra.insert("proactive".into(), merged.clone());
                let _ = save_config(&root, &cfg);
                broadcast_value(json!({ "type": "apply", "config": config_with_extra_motions(&cfg) }));
                true
            }
            "voice-set" => {
                let patch = msg.get("patch").cloned().unwrap_or(Value::Null);
                let payload: Value =
                    serde_json::from_str(&crate::pet_voice::set_json(&exe_root(), &patch.to_string()))
                        .unwrap_or(Value::Null);
                post_console(json!({ "type": "voice", "status": payload }));
                true
            }
            "voice-speak" => {
                let text = msg.get("text").and_then(Value::as_str).unwrap_or("").to_string();
                std::thread::spawn(move || {
                    let payload: Value = serde_json::from_str(&crate::pet_voice::speak_json(
                        &exe_root(),
                        &text,
                    ))
                    .unwrap_or(Value::Null);
                    post_console(json!({ "type": "voice", "spoken": payload }));
                });
                true
            }
            "persona-load" => {
                post_console(persona_payload_at(&exe_root(), None));
                true
            }
            "persona-activate" => {
                let root = exe_root();
                let id = msg
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                match activate_pet_persona_at(&root, &id) {
                    Ok(()) => post_console(persona_payload_at(&root, Some(true))),
                    Err(error) => {
                        let mut payload = persona_payload_at(&root, Some(false));
                        payload["error"] = Value::String(error);
                        post_console(payload);
                    }
                }
                true
            }
            "persona-save" => {
                let root = exe_root();
                let text = msg.get("text").and_then(Value::as_str).unwrap_or("").to_string();
                let saved = save_persona_text_at(&root, &text).is_ok();
                post_console(persona_payload_at(&root, Some(saved)));
                true
            }
            "memory-load" => {
                post_console(memory_payload());
                true
            }
            "memory-clear" => {
                let kind = msg.get("kind").and_then(Value::as_str).unwrap_or("memory");
                let payload: Value = serde_json::from_str(&crate::memory::clear_pet_list_json(
                    &exe_root(),
                    kind,
                ))
                .unwrap_or(Value::Null);
                let _ = payload;
                post_console(memory_payload());
                true
            }
            "memory-delete" => {
                let kind = msg.get("kind").and_then(Value::as_str).unwrap_or("memory");
                let text = msg.get("text").and_then(Value::as_str).unwrap_or("");
                let payload: Value = serde_json::from_str(&crate::memory::delete_pet_entry_json(
                    &exe_root(),
                    kind,
                    text,
                ))
                .unwrap_or(Value::Null);
                let _ = payload;
                post_console(memory_payload());
                true
            }
            "model-meta" => {
                // 显示窗上报模型能力（参数 / 表情 / 物理 / 部件）：缓存 + 转给控制台。
                cache_model_meta(msg.get("meta").cloned().unwrap_or(Value::Null));
                true
            }
            "model-meta-load" => {
                // 控制台切到调试页 / 刚打开：把缓存那份回填（可能还是 null）。
                post_console(json!({ "type": "model-meta", "meta": cached_model_meta() }));
                true
            }
            "reset-shape" => {
                reset_shape_now();
                true
            }
            "debug-param" => {
                // 调试页滑条：即时生效但**不落盘**（用户只是试；要记住走「置顶参数」）。
                let id = msg.get("id").and_then(Value::as_str).unwrap_or("");
                let value = msg.get("value").and_then(Value::as_f64).unwrap_or(0.0);
                if !id.is_empty() {
                    let _ = debug_json(
                        &json!({ "param": { "id": id, "value": value }, "persist": false })
                            .to_string(),
                    );
                }
                true
            }
            "debug-expression" => {
                let name = msg.get("name").and_then(Value::as_str).unwrap_or("");
                // 表情要记住（v1 同口径：按模型持久化，切回旧模型恢复它自己的表情）。
                let _ = debug_json(&json!({ "expression": name }).to_string());
                true
            }
            "shape-preview" => {
                // 控制台正在拖滑条：把预期值直接转给显示窗（不落盘），松手后由 `set-config` 落。
                let shape = msg.get("shape").cloned().unwrap_or(Value::Null);
                let mut out = json!({ "type": "shape" });
                if let Value::Object(map) = &shape {
                    for key in ["scale", "rotation", "offsetX", "offsetY"] {
                        if let Some(v) = map.get(key) {
                            if let Value::Object(target) = &mut out {
                                target.insert(key.to_string(), v.clone());
                            }
                        }
                    }
                }
                send_page_message(out);
                true
            }
            // CMD-060 Item 1：导入模型后页面要一份新模型的热键表（模型目录刚换过，
            // 页面手里的旧列表属于上一个模型）。
            "hotkeys-load" => {
                let root = exe_root();
                let cfg = load_config(&root);
                let hotkeys = match pet_model_dir(&cfg.model) {
                    Ok(dir) => read_hotkeys(&dir),
                    Err(_) => Vec::new(),
                };
                post_console(json!({ "type": "hotkeys", "hotkeys": hotkeys }));
                true
            }
            "debug-pin" => {
                // 参数置顶：把「模型 + 参数 + 值」记进配置旁挂的 `debugPins`，
                // 页面每帧把该参数写回这个值（v1「参数置顶」同语义）。
                let param = msg.get("param").and_then(Value::as_str).unwrap_or("").to_string();
                let value = msg.get("value").and_then(Value::as_f64).unwrap_or(0.0);
                let root = exe_root();
                let mut cfg = load_config(&root);
                let mut pins = cfg
                    .extra
                    .get("debugPins")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let model = cfg.model.clone();
                if !model.is_empty() && !param.is_empty() {
                    if !pins.is_object() {
                        pins = json!({});
                    }
                    if let Value::Object(map) = &mut pins {
                        let entry = map
                            .entry(model.clone())
                            .or_insert_with(|| json!({}));
                        if let Value::Object(per_model) = entry {
                            per_model.insert(param.clone(), json!(value));
                        }
                    }
                }
                cfg.extra.insert("debugPins".into(), pins.clone());
                let _ = save_config(&root, &cfg);
                broadcast_value(json!({ "type": "pin-param", "param": param, "value": value }));
                true
            }
            // ── 调试页：`*.exp3.json` / `*.cdi3.json` 清单（CMD-035 Item 3）──
            "debug-files" => {
                let root = exe_root();
                let cfg = load_config(&root);
                let payload: Value = serde_json::from_str(&exp3_files_json(&cfg.model))
                    .unwrap_or(Value::Null);
                post_console(json!({ "type": "debug-files", "files": payload }));
                true
            }
            // 参数置顶表整表保存（`lunac.params.json`）＋ 立刻推给显示窗（不用重启）。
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
                post_console(json!({ "type": "params-saved", "ok": saved, "params": params }));
                true
            }
            // 「置顶参数」立即生效（CMD-035）：立刻推 `pin-param` 给显示窗的 `applyPins`。
            "pin-param" => {
                let param = msg.get("param").and_then(Value::as_str).unwrap_or("").to_string();
                let value = msg.get("value").and_then(Value::as_f64).unwrap_or(0.0);
                if param.is_empty() {
                    post_console(json!({ "type": "pin-param", "ok": false, "error": "先选一个参数" }));
                    return true;
                }
                let root = exe_root();
                let cfg = load_config(&root);
                let mut params = match pet_model_dir(&cfg.model) {
                    Ok(dir) => read_params(&dir),
                    Err(_) => Vec::new(),
                };
                params.retain(|item| item.get("id").and_then(Value::as_str) != Some(param.as_str()));
                params.push(json!({ "id": param, "value": value }));
                let saved = match pet_model_dir(&cfg.model) {
                    Ok(dir) => write_params(&dir, &params).is_ok(),
                    Err(_) => false,
                };
                broadcast_value(json!({ "type": "pin-param", "param": param, "value": value }));
                post_console(json!({ "type": "pin-param", "ok": true, "saved": saved,
                    "param": param, "value": value, "params": params }));
                true
            }
            // 热键：`.vtube.json` 自动导入（CMD-035 Item 3）。
            "hotkeys-import-vtube" => {
                let file = msg.get("path").and_then(Value::as_str).unwrap_or("").to_string();
                let imported = read_vtube_hotkeys(&file);
                let hotkeys = normalize_hotkeys(Some(&Value::Array(imported.0.clone())));
                let root = exe_root();
                let cfg = load_config(&root);
                let saved = if imported.1.is_empty() {
                    match pet_model_dir(&cfg.model) {
                        Ok(dir) => persist_hotkeys(&dir, &hotkeys).is_ok(),
                        Err(_) => false,
                    }
                } else {
                    false
                };
                post_console(json!({
                    "type": "hotkeys",
                    "hotkeys": hotkeys,
                    "saved": saved,
                    "error": imported.1,
                    "source": "vtube",
                }));
                true
            }
            // 热键：单条启用 / 停用（旧口径：页面发整表）。留着兼容，但开关一律以
            // 盘上那条为准 —— 否则一次旧快照就能把别条刚打开的开关抹掉。
            "hotkeys-toggle" => {
                let hotkeys = normalize_hotkeys(msg.get("hotkeys"));
                let root = exe_root();
                let cfg = load_config(&root);
                let (hotkeys, saved) = match pet_model_dir(&cfg.model) {
                    Ok(dir) => {
                        let merged = merge_enabled_from_disk(&dir, hotkeys);
                        let ok = persist_hotkeys(&dir, &merged).is_ok();
                        (merged, ok)
                    }
                    Err(_) => (hotkeys, false),
                };
                post_console(json!({ "type": "hotkeys", "hotkeys": hotkeys, "saved": saved }));
                true
            }
            // 热键：恢复默认（空表 = 全部停用，v1 同口径）。
            "hotkeys-reset" => {
                let hotkeys = normalize_hotkeys(Some(&json!([])));
                let root = exe_root();
                let cfg = load_config(&root);
                let saved = match pet_model_dir(&cfg.model) {
                    Ok(dir) => persist_hotkeys(&dir, &hotkeys).is_ok(),
                    Err(_) => false,
                };
                post_console(json!({ "type": "hotkeys", "hotkeys": hotkeys, "saved": saved,
                    "reset": true }));
                true
            }
            // 热键：`hotkeyStates` 主题内状态（按动作名记「开 / 关」，切主题后恢复）。
            "hotkey-states-save" => {
                let states = msg.get("states").cloned().unwrap_or_else(|| json!({}));
                let root = exe_root();
                let mut cfg = load_config(&root);
                cfg.extra.insert("hotkeyStates".into(), states.clone());
                let saved = save_config(&root, &cfg).is_ok();
                post_console(json!({ "type": "hotkey-states", "states": states,
                    "saved": saved }));
                true
            }
            // 「新建动作」（CMD-035 Item 3）：按模板生成 `*.motion3.json`。
            "motions-create" => {
                let name = msg.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                let ids: Vec<String> = msg
                    .get("ids")
                    .and_then(Value::as_array)
                    .map(|list| {
                        list.iter()
                            .filter_map(|item| item.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let duration = msg.get("duration").and_then(Value::as_f64).unwrap_or(2.0);
                let value = msg.get("value").and_then(Value::as_f64).unwrap_or(0.0);
                // CMD-061 Item 1：物理参数**默认就包含**（页面上不再有这个开关）。
                // 缺字段即 `true`；显式传 `false` 仍然认（AI / 旧页面还能关掉）。
                let include_physics = msg
                    .get("includePhysics")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let root = exe_root();
                let cfg = load_config(&root);
                let payload: Value = serde_json::from_str(&motion_create_json(
                    &cfg.model,
                    &name,
                    &ids,
                    duration,
                    value,
                    include_physics,
                ))
                .unwrap_or(Value::Null);
                post_console(json!({ "type": "motion-created", "result": payload }));
                // 新动作要真的进引擎的 `'Lunac'` 组：重挂一次模型（CMD-055 Item 4）。
                if payload.get("ok") == Some(&Value::Bool(true)) {
                    broadcast_value(config_reload_payload(&cfg));
                }
                post_console(builtin_console_state());
                true
            }
            "motions-meta" => {
                let name = msg.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                let root = exe_root();
                let cfg = load_config(&root);
                let payload: Value =
                    serde_json::from_str(&motion_meta_json(&cfg.model, &name)).unwrap_or(Value::Null);
                post_console(json!({ "type": "motion-meta", "name": name, "result": payload }));
                true
            }
            "motions-rename" => {
                let from = msg.get("from").and_then(Value::as_str).unwrap_or("").to_string();
                let to = msg.get("to").and_then(Value::as_str).unwrap_or("").to_string();
                let root = exe_root();
                let cfg = load_config(&root);
                let payload: Value =
                    serde_json::from_str(&motion_rename_json(&cfg.model, &from, &to))
                        .unwrap_or(Value::Null);
                post_console(json!({ "type": "motion-renamed", "result": payload }));
                // 文件名变了，引擎里的组也得跟着重建（CMD-055 Item 4）。
                if payload.get("ok") == Some(&Value::Bool(true)) {
                    broadcast_value(config_reload_payload(&cfg));
                }
                post_console(builtin_console_state());
                true
            }
            // 动作页的「循环常驻」勾选（单个动作粒度）。
            "idle-motion" => {
                let name = msg.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                let on = msg.get("on") == Some(&Value::Bool(true));
                let root = exe_root();
                let cfg = load_config(&root);
                let payload: Value =
                    serde_json::from_str(&set_idle_motion_json(&cfg.model, &name, on))
                        .unwrap_or(Value::Null);
                broadcast_value(json!({ "type": "apply",
                    "config": config_with_extra_motions(&cfg) }));
                post_console(json!({
                    "type": "idle-motions",
                    "ok": payload.get("ok").cloned().unwrap_or(Value::Bool(false)),
                    // 控制台拿动作**名**比对 `CONS.idleMotions`（完整路径只在显示窗用）。
                    "idleMotions": idle_motions(&cfg.model),
                }));
                true
            }
            // 动作链整表保存（新建 / 改 / 删都走这一条）。
            "chains-save" => {
                let chains = msg.get("chains").cloned().unwrap_or_else(|| json!([]));
                let root = exe_root();
                let cfg = load_config(&root);
                let saved = match pet_model_dir(&cfg.model) {
                    Ok(dir) => {
                        let list = chains.as_array().cloned().unwrap_or_default();
                        write_chains(&dir, &list).is_ok()
                    }
                    Err(_) => false,
                };
                post_console(json!({ "type": "chains", "chains": chains, "saved": saved }));
                true
            }
            // 动作链：直接播页面递上来的那条（不必先存盘）。
            "chains-play-steps" => {
                let steps = msg.get("steps").cloned().unwrap_or_else(|| json!([]));
                let loop_play = msg.get("loop").and_then(Value::as_bool).unwrap_or(false);
                if let Some(steps) = steps.as_array() {
                    if !steps.is_empty() {
                        broadcast_value(json!({
                            "type": "chain",
                            "chain": { "steps": steps },
                            "loop": loop_play,
                        }));
                    }
                }
                true
            }
            // CMD-061 Item 4：每个动作自己的参数链（整表替换，keyed by 动作名）。
            "motion-chains-save" => {
                let data = msg
                    .get("motionChains")
                    .cloned()
                    .unwrap_or_else(|| json!({ "motions": {} }));
                let root = exe_root();
                let cfg = load_config(&root);
                let saved = match pet_model_dir(&cfg.model) {
                    Ok(dir) => write_motion_chains(&dir, &data).is_ok(),
                    Err(_) => false,
                };
                post_console(json!({
                    "type": "motion-chains",
                    "motionChains": data,
                    "saved": saved,
                }));
                true
            }
            // CMD-061 Item 3：调试参数的自定义别名 / 说明（整表替换）。
            "param-aliases-save" => {
                let aliases = msg
                    .get("paramAliases")
                    .cloned()
                    .unwrap_or_else(|| json!({ "aliases": {} }));
                let root = exe_root();
                let cfg = load_config(&root);
                let saved = match pet_model_dir(&cfg.model) {
                    Ok(dir) => write_param_aliases(&dir, &aliases).is_ok(),
                    Err(_) => false,
                };
                let payload = match pet_model_dir(&cfg.model) {
                    Ok(dir) => read_param_aliases(&dir),
                    Err(_) => aliases,
                };
                post_console(json!({
                    "type": "param-aliases",
                    "paramAliases": payload,
                    "saved": saved,
                }));
                true
            }
            // 语音页：拉起 / 停掉 gsv_server（阻塞，丢后台）。
            "voice-start" => {
                std::thread::spawn(|| {
                    let payload: Value =
                        serde_json::from_str(&crate::pet_voice::start_service_json(&exe_root()))
                            .unwrap_or(Value::Null);
                    post_console(json!({ "type": "voice", "started": payload }));
                });
                true
            }
            "voice-stop" => {
                let payload: Value = serde_json::from_str(&crate::pet_voice::stop_service_json())
                    .unwrap_or(Value::Null);
                post_console(json!({ "type": "voice", "stopped": payload }));
                true
            }
            "voice-refresh" => {
                let payload: Value =
                    serde_json::from_str(&crate::pet_voice::status_json(&exe_root()))
                        .unwrap_or(Value::Null);
                post_console(json!({ "type": "voice", "status": payload }));
                true
            }
            "voice-pick-audio" => {
                let payload: Value =
                    serde_json::from_str(&crate::pet_voice::pick_audio_json())
                        .unwrap_or(Value::Null);
                post_console(json!({ "type": "voice", "picked": payload }));
                true
            }
            // ── GPT-SoVITS 模型下载（CMD-060 Item 7）──────────────────────
            //
            // 下载走插件市场那套「安装闸 + 断点续传」，这里只负责三件事：
            //   1. 后台线程里发车（`fetch_index_with_config` 取索引 →
            //      `install_dependencies_for("pet", …)` 下 `lunac-plugin.json`
            //      里声明的依赖）；
            //   2. 每 400ms 把 `install_state()` 作为 `voice-download-progress` 推给页面；
            //   3. 结束后回 `voice-download-done` + 刷新一份 `voice` 状态。
            "voice-download" => {
                std::thread::spawn(|| {
                    let root = exe_root();
                    // 下载本身是同步阻塞的：丢到 work 线程，本线程专职 400ms 报一次进度。
                    let work = std::thread::spawn(move || {
                        let plugins = crate::plugin_market::plugins_dir(&root);
                        // 先登记索引请求（取不到索引也要继续：包已经在盘上、只缺依赖
                        // 的情况（用户删过 gsv 目录）索引帮不上忙）。
                        let _ = crate::plugin_market::fetch_index_with_config(&root);
                        crate::plugin_market::install_dependencies_for("pet", &plugins)
                    });
                    loop {
                        let state = crate::plugin_market::install_state();
                        post_console(
                            json!({ "type": "voice-download-progress", "state": state }),
                        );
                        if work.is_finished() && !state.active {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(400));
                    }
                    let mut error = String::new();
                    let mut ok = match work.join() {
                        Ok(Ok(_)) => true,
                        Ok(Err(e)) => {
                            error = e;
                            false
                        }
                        Err(_) => {
                            error = "下载线程异常退出".to_string();
                            false
                        }
                    };
                    // 下完再看一眼体检结果：依赖可能「下完了但没解开」。
                    let status: Value =
                        serde_json::from_str(&crate::pet_voice::status_json(&exe_root()))
                            .unwrap_or(Value::Null);
                    if ok && status.get("assetsReady") != Some(&Value::Bool(true)) {
                        ok = false;
                        error = "依赖已下载，但 GPT-SoVITS 运行包仍未就绪".to_string();
                    }
                    post_console(json!({ "type": "voice", "status": status }));
                    post_console(json!({
                        "type": "voice-download-done",
                        "ok": ok,
                        "error": error,
                    }));
                });
                true
            }
            "voice-download-cancel" => {
                crate::plugin_market::cancel_dependency_install();
                post_console(json!({ "type": "voice-download-cancelled" }));
                true
            }
            // 手动下载入口（GitHub / HuggingFace）：只放行 https，其余一律拒绝。
            "voice-open-url" => {
                let url = msg
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let ok = url.len() > 8
                    && url.to_ascii_lowercase().starts_with("https://")
                    && !url.contains([' ', '"', '\'', '<', '>'])
                    && open_external(&url);
                post_console(json!({
                    "type": "voice-open-url-done",
                    "ok": ok,
                    "error": if ok { "" } else { "只允许打开 https 链接" },
                }));
                true
            }
            // 人格 / 成长建议两步走（CMD-035 Item 4）：
            //   第 1 步 `growth-suggest` → 回一条建议正文；
            //   第 2 步用户点「接受」→ `persona-merge` 把它并进人格文件。
            "growth-suggest" => {
                let topic = msg
                    .get("topic")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                // 建议正文由 agent 侧写进 `suggestions` 清单（`Remember` 的技能 / 人格
                // 作用域那一份）；这里把**待处理的那几条**取回来给页面填文本框。
                let root = exe_root();
                let pending = crate::memory::list_pet_entries(&root, "suggestions").unwrap_or_default();
                let joined = pending.join("\n\n");
                post_console(json!({
                    "type": "growth-suggest",
                    "topic": topic,
                    "ok": true,
                    "pending": pending,
                    "suggestion": joined,
                    "hint": if pending.is_empty() {
                        "还没有待处理的建议：让 AI 复盘一次，或直接在上面的框里自己写。"
                    } else {
                        "下面是要并入人格的内容，确认后点「接受并入人格」。"
                    },
                }));
                true
            }
            "persona-merge" => {
                let root = exe_root();
                let suggestion = msg
                    .get("suggestion")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let merged: Value = serde_json::from_str(&crate::memory::merge_persona_suggestion_json(
                    &root,
                    &suggestion,
                ))
                .unwrap_or(Value::Null);
                let ok = merged.get("ok").and_then(Value::as_bool).unwrap_or(false);
                if ok {
                    // `merge_persona_suggestion_json` 已经改写了 `.md`：再按新正文同步
                    // 激活的桌宠预设，并最后重写一次原文（顺序见 `save_persona_text_at`）。
                    let text = read_persona_for(&root);
                    let _ = save_persona_text_at(&root, &text);
                }
                let mut payload = persona_payload_at(&root, Some(ok));
                payload["merged"] = merged;
                post_console(payload);
                true
            }
            // 重启 AI（人格改完让它重新读一遍）。
            "restart-ai" => {
                crate::agent::stop();
                let started = crate::agent::start(&exe_root());
                post_console(json!({
                    "type": "ai-restarted",
                    "ok": started.is_ok(),
                    "error": started.err().unwrap_or_default(),
                }));
                true
            }
            "flow-resize-end" => {                // 拖右下角改窗口大小（CMD-035）：页面把最终尺寸交回来，落盘并套用。
                let w = msg.get("winW").and_then(Value::as_f64);
                let h = msg.get("winH").and_then(Value::as_f64);
                if w.is_some() || h.is_some() {
                    let mut patch = Map::new();
                    if let Some(w) = w {
                        patch.insert("winW".into(), json!(w));
                    }
                    if let Some(h) = h {
                        patch.insert("winH".into(), json!(h));
                    }
                    let _ = apply_json(&Value::Object(patch).to_string());
                }
                true
            }
            _ => false,
        }
    }

    fn handle_display_message(hwnd: HWND, kind: &str, msg: &Value) {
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

    pub(super) fn run(mode: HostMode, gen: usize) -> Result<(), String> {
        // RAII：无论正常退出、`?` 提前返回还是 panic 展开，都把「这一代」的状态收干净
        // —— 且只在自己还是当前代时清（旧线程不能抹掉新窗口的句柄）。
        let _guard = GenGuard::new(mode, gen);
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }

        let root = exe_root();
        let cfg = load_config(&root);
        let scale = {
            // 建窗之前先按系统 DPI 估算尺寸（建完再用 GetDpiForWindow 精修）。
            #[cfg(windows)]
            {
                use windows::Win32::UI::HiDpi::{GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
                unsafe { let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); }
                let dpi = unsafe { GetDpiForSystem() };
                if dpi == 0 { 1.0 } else { dpi as f64 / 96.0 }
            }
        };
        let is_console = mode == HostMode::Console;
        // 控制台是独立窗：尺寸 / 位置都不跟桌宠配置走，也不落盘。
        let (x, y, w, h) = if is_console {
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let monitor = unsafe {
                MonitorFromPoint(
                    windows::Win32::Foundation::POINT { x: 0, y: 0 },
                    MONITOR_DEFAULTTOPRIMARY,
                )
            };
            let mut right = 1280;
            let mut bottom = 800;
            if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
                right = info.rcWork.right;
                bottom = info.rcWork.bottom;
            }
            let cw = (CONSOLE_WIN_W * scale).round() as i32;
            let ch = (CONSOLE_WIN_H * scale).round() as i32;
            (
                ((right - cw) / 2).max(0),
                ((bottom - ch) / 2).max(0),
                cw,
                ch,
            )
        } else {
            default_rect(&cfg, scale)
        };

        let instance: HINSTANCE = unsafe {
            GetModuleHandleW(None)
                .map(|m| HINSTANCE(m.0))
                .map_err(|e| format!("GetModuleHandleW 失败：{e}"))?
        };
        let class = w!("LunacPetWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }

        let hwnd = unsafe {
            CreateWindowExW(
                // 控制台：APPWINDOW（进任务栏 / Alt+Tab，被别的应用盖住后还能找回）
                //        + WINDOWEDGE 之外的可激活样式，输入框要能打字。
                // 显示窗：TOOLWINDOW（不进 Alt+Tab）+ TOPMOST + NOACTIVATE（点它不抢焦点）。
                if is_console {
                    WS_EX_APPWINDOW
                } else {
                    WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE
                },
                class,
                if is_console { w!("Lunac 桌宠控制台") } else { w!("Lunac 桌宠") },
                WS_POPUP, // 先不显示，等页面加载完再 Show（避免白色闪一下）
                x,
                y,
                w,
                h,
                None,
                None,
                Some(instance),
                None,
            )
        }
        .map_err(|e| format!("CreateWindowExW 失败：{e}"))?;

        if is_console {
            CONSOLE_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
            CONSOLE_OPEN.store(true, Ordering::SeqCst);
        } else {
            PET_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
            PET_OPEN.store(true, Ordering::SeqCst);
            // 启动即注册全局热键（CMD-055 Item 4）：窗口句柄一有就注册，
            // `WM_HOTKEY` 才会打进来。失败只是「热键按了没反应」，不影响窗口。
            let count = reload_hotkeys();
            crate::log::info(format!("[lunac-pet] 全局热键已注册 {count} 条"));
            // CMD-062 Item 1：事件驱动的主动反应调度（只在显示窗起，控制台不做）。
            start_proactive_worker();
        }
        UI.with(|ui| ui.borrow_mut().config = cfg.clone());

        // 透明：DWM 空 region（tao/wry 同款配方）。窗口本身不擦背景。
        // 控制台是不透明面板，不能套这个 —— 套了整个窗会变成镂空。
        if !is_console {
            unsafe {
                let region = CreateRectRgn(0, 0, -1, -1);
                let bb = DWM_BLURBEHIND {
                    dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
                    fEnable: true.into(),
                    hRgnBlur: region,
                    fTransitionOnMaximized: false.into(),
                };
                let _ = DwmEnableBlurBehindWindow(hwnd, &bb);
                // P0-1：`CreateRectRgn` 是调用方拥有的 GDI 句柄，DWM 只用不改，
                // 不删就是每开一次桌宠泄漏一个 region。
                let _ = DeleteObject(region.into());
            }
        }

        // P0-1：WebView2 起不来时把已经建好的窗口与「已打开」标志一起回滚 ——
        // 否则宿主状态说「桌宠开着」，实际是一块空窗（再点「显示」也不会重建）。
        if let Err(e) = install_webview(
            hwnd,
            if is_console { CONSOLE_PAGE_URL } else { HOST_PAGE_URL },
        ) {
            let _ = unsafe { DestroyWindow(hwnd) };
            clear_state(mode, gen);
            return Err(format!("WebView2 初始化失败：{e}"));
        }

        if is_console {
            // **控制台的 `/fs/<hex>` 白名单也读本线程的 `UI.config`**：这里必须先把盘上
            // 那份灌进去，否则控制台里的模型预览图 / 头像全 403（页面换了模型也一样）。
            UI.with(|ui| ui.borrow_mut().config = load_config(&exe_root()));
            // 控制台只要位置与尺寸，不套显示窗那套（穿透 / 置顶 / 显隐会互相打架）。
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    x,
                    y,
                    w,
                    h,
                    SET_WINDOW_POS_FLAGS(0x0004 | 0x0010), // SWP_NOZORDER | SWP_NOACTIVATE
                )
            };
            resize_webview(hwnd);
            // 建完就抬到最前：静默创建会被 Windows 塞到最底下，用户会以为「没打开」。
            crate::log::info("[lunac-pet] 控制台窗口创建完成，抬到前台");
            raise_foreground(hwnd);
            // 让控制台立刻拿到当前状态（模型 / 动作 / 热键 / 语音 / 人格 / 记忆）。
            request_console_state();
        } else {
            // 初次套用（位置 / 尺寸 / 置顶 / 穿透 / 显隐）。
            apply_config(hwnd, cfg.clone());

            if cfg.visible {
                let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
                let _ = unsafe { UpdateWindow(hwnd) };
            }
            push_event(json!({ "type": "ready" }));
        }

        let mut msg = MSG::default();
        loop {
            let ret = unsafe { GetMessageW(&mut msg, None, 0, 0).0 };
            match ret {
                -1 | 0 => break,
                _ => {
                    let _ = unsafe { TranslateMessage(&msg) };
                    unsafe { DispatchMessageW(&msg) };
                }
            }
        }
        // 收尾在 `GenGuard::drop` 里（面板退出 / `?` 提前返回 / panic 三种情况都覆盖）。
        Ok(())
    }

    /// 控制台刚起来时先把「当前状态」推一遍（页面 `console-ready` 之外的双保险：
    /// 页面脚本若因某种原因没发出握手，控制台也不会空着）。
    fn request_console_state() {
        post_console(builtin_console_state());
        // 模型元数据是显示窗给的：缓存里有就一起回填（调试页滑条 / 表情按钮）。
        post_console(json!({ "type": "model-meta", "meta": cached_model_meta() }));
        // 「更换形象」在控制台还没开时就点下了：这里补投那一次焦点请求。
        if CONSOLE_FOCUS_MODEL.swap(false, Ordering::SeqCst) {
            post_console(json!({ "type": "focus-model" }));
        }
    }

    /// 把一条消息直接投给控制台窗的 WebView（window 线程内调用）。
    fn post_console(value: Value) {
        push_broadcast(true, value);
    }
}

// ══════════════════════════════════════════════════════════════════
//  单测（纯逻辑，不建窗口）
// ══════════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_match_v1_window() {
        let cfg = parse_config("{}");
        assert_eq!(cfg.scale, 1.0);
        assert_eq!(cfg.win_w, 320.0);
        assert_eq!(cfg.win_h, 510.0);
        assert!(!cfg.click_through);
        assert!(cfg.topmost);
        assert!(cfg.visible);
    }

    #[test]
    fn config_normalize_clamps_and_keeps_v1_fields() {
        let cfg = parse_config(
            r#"{"scale":99,"rotation":-999,"winW":1,"winH":99999,
                "expressions":{"C:/m.model3.json":"smile"},"tts":true,
                "clickThrough":true,"image":" C:/a.png ","model":"  "}"#,
        );
        assert_eq!(cfg.scale, 1.0); // 越界回落 1（与 v1 loadConfig 同口径）
        assert_eq!(cfg.rotation, -180.0);
        assert_eq!(cfg.win_w, 160.0);
        assert_eq!(cfg.win_h, 1200.0);
        assert_eq!(cfg.image, "C:/a.png");
        assert!(cfg.model.is_empty());
        assert!(cfg.click_through);
        // v1 的其它字段原样保留（不能因为 v2 不认识就抹掉）。
        assert!(cfg.extra.contains_key("expressions"));
        assert_eq!(cfg.extra.get("tts"), Some(&Value::Bool(true)));
    }

    #[test]
    fn config_roundtrip_keeps_field_names() {
        let cfg = parse_config(r#"{"image":"C:/pet.gif","clickThrough":false}"#);
        let text = serde_json::to_string(&cfg).unwrap();
        assert!(text.contains("\"clickThrough\""));
        assert!(text.contains("\"winW\""));
        let again = parse_config(&text);
        assert_eq!(again.image, "C:/pet.gif");
    }

    #[test]
    fn proactive_defaults_match_v1() {
        let value = normalize_proactive(None, None);
        assert_eq!(value["enabled"], Value::Bool(false));
        assert_eq!(value["intervalMin"], 30);
        assert_eq!(value["dailyCap"], 20);
        assert_eq!(value["screenPollSec"], 20);
        assert_eq!(value["screenMinGapSec"], 600);
        assert_eq!(value["screenDiff"], 12);
        assert_eq!(value["date"], "");
        assert_eq!(value["used"], 0);
    }

    #[test]
    fn proactive_clamps_numbers_and_merges_patch() {
        let current = json!({"enabled": true, "intervalMin": 45, "dailyCap": 20,
            "date": "2026-11-15", "used": 3});
        let value = normalize_proactive(
            Some(&current),
            Some(&json!({"intervalMin": 0, "screenDiff": 999, "dailyCap": -5})),
        );
        // 数字越界 ⇒ 夹到区间；未出现在 patch 里的字段沿用盘上值。
        assert_eq!(value["enabled"], Value::Bool(true));
        assert_eq!(value["intervalMin"], 1);
        assert_eq!(value["dailyCap"], 0);
        assert_eq!(value["screenDiff"], 64);
        assert_eq!(value["date"], "2026-11-15");
        assert_eq!(value["used"], 3);
    }

    #[test]
    fn proactive_migrates_legacy_keys_and_resets_used() {
        let current = json!({"date": "2026-11-15", "used": 7});
        let value = normalize_proactive(
            Some(&current),
            Some(&json!({"autoShot": true, "screenWatchSec": 60, "used": 0})),
        );
        assert_eq!(value["enabled"], Value::Bool(true));
        assert_eq!(value["screenPollSec"], 60);
        // 旧键不会留在输出里（迁移即收敛）。
        assert!(value.get("autoShot").is_none());
        assert!(value.get("screenWatchSec").is_none());
        assert_eq!(value["used"], 0);
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-pet-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn motion_file_name_rejects_paths_and_wrong_suffix() {
        assert!(motion_file_name("a.motion3.json").is_ok());
        assert!(motion_file_name("../a.motion3.json").is_err());
        assert!(motion_file_name("sub/a.motion3.json").is_err());
        assert!(motion_file_name("a.json").is_err());
    }

    /// 热键的分层表情走 `setExpressionLayer`，引擎那条路只读小写 `id / value / blend`；
    /// exp3 原文是大写。这里补别名，两条读法都要能读到同一份参数。
    #[test]
    fn exp3_parameters_get_lowercase_aliases_for_expression_layers() {
        let source = r#"{"Type":"Live2D Expression","Parameters":[
            {"Id":"fase142","Value":1.0,"Blend":"Add"}]}"#;
        let out = normalize_exp3_parameter_keys(
            std::path::Path::new("x.exp3.json"),
            source.as_bytes().to_vec(),
        );
        let doc: Value = serde_json::from_slice(&out).unwrap();
        let param = &doc["Parameters"][0];
        // 大写原样保留（Live2D 库自己那条解析路径还要用它）。
        assert_eq!(param["Id"], json!("fase142"));
        assert_eq!(param["Value"], json!(1.0));
        assert_eq!(param["Blend"], json!("Add"));
        // 小写别名补齐。
        assert_eq!(param["id"], json!("fase142"));
        assert_eq!(param["value"], json!(1.0));
        assert_eq!(param["blend"], json!("Add"));

        // 不是 exp3 ⇒ 一个字节都不改。
        let plain = normalize_exp3_parameter_keys(
            std::path::Path::new("model3.json"),
            source.as_bytes().to_vec(),
        );
        assert_eq!(plain, source.as_bytes());

        // 坏 JSON / 没 Parameters ⇒ 原样返回，不 panic。
        let broken = b"not json".to_vec();
        assert_eq!(
            normalize_exp3_parameter_keys(std::path::Path::new("a.exp3.json"), broken.clone()),
            broken
        );
        let no_params = br#"{"Parameters":[]}"#.to_vec();
        assert_eq!(
            normalize_exp3_parameter_keys(
                std::path::Path::new("a.exp3.json"),
                no_params.clone()
            ),
            no_params
        );
    }

    #[test]
    fn motion_listing_is_recursive_and_sorted_by_path() {
        let dir = temp_dir("motion-list");
        let model = dir.join("m.model3.json");
        std::fs::write(&model, "{}").unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("b.motion3.json"), "{}").unwrap();
        std::fs::write(dir.join("sub").join("a.motion3.json"), "{}").unwrap();
        std::fs::write(dir.join("ignore.json"), "{}").unwrap();
        let files = list_motion_files(&dir.to_string_lossy()).unwrap();
        let names: Vec<String> = files.iter().map(|file| file.name.clone()).collect();
        assert_eq!(names, vec!["b".to_string(), "a".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn motion_write_rename_delete_round_trip() {
        let dir = temp_dir("motion-ops");
        let model = dir.join("m.model3.json");
        std::fs::write(&model, "{}").unwrap();
        let model_text = model.to_string_lossy().to_string();

        let written = motion_write_json(&model_text, "gen.motion3.json", "{}");
        let value: Value = serde_json::from_str(&written).unwrap();
        assert_eq!(value["ok"], Value::Bool(true));
        // 同名再建 ⇒ 拒绝（不覆盖用户 / 作者的动作）。
        let again: Value =
            serde_json::from_str(&motion_write_json(&model_text, "gen.motion3.json", "{}"))
                .unwrap();
        assert_eq!(again["ok"], Value::Bool(false));

        let renamed: Value = serde_json::from_str(&motion_rename_json(
            &model_text,
            "gen.motion3.json",
            "renamed.motion3.json",
        ))
        .unwrap();
        assert_eq!(renamed["ok"], Value::Bool(true));
        assert!(dir
            .join("lunac-live2d")
            .join("motions")
            .join("renamed.motion3.json")
            .is_file());

        let deleted: Value =
            serde_json::from_str(&motion_delete_json(&model_text, "renamed.motion3.json"))
                .unwrap();
        assert_eq!(deleted["ok"], Value::Bool(true));
        let files = list_motion_files(&dir.to_string_lossy()).unwrap();
        assert!(files.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `motions-delete` 必须能删 `lunac-live2d/motions/` 里的动作（CMD-035）。
    ///
    /// 回归：只查模型根的话，「新建动作」刚生成的文件点「删除」会没反应。
    #[test]
    fn motion_delete_reaches_the_sidecar_motions_folder() {
        let dir = temp_dir("motion-delete-side");
        let model = dir.join("m.model3.json");
        std::fs::write(&model, "{}").unwrap();
        let model_text = model.to_string_lossy().to_string();
        let side = dir.join("lunac-live2d").join("motions");
        std::fs::create_dir_all(&side).unwrap();
        let target = side.join("lunac_idle.motion3.json");
        std::fs::write(&target, "{}").unwrap();
        // 作者自带的动作（在模型根）：同样要能删。
        let root_level = dir.join("author.motion3.json");
        std::fs::write(&root_level, "{}").unwrap();

        assert!(target.is_file() && root_level.is_file());

        let deleted: Value =
            serde_json::from_str(&motion_delete_json(&model_text, "lunac_idle.motion3.json"))
                .unwrap();
        assert_eq!(deleted["ok"], Value::Bool(true), "sidecar 动作应能删除：{deleted}");
        assert!(!target.exists());

        let deleted: Value =
            serde_json::from_str(&motion_delete_json(&model_text, "author.motion3.json")).unwrap();
        assert_eq!(deleted["ok"], Value::Bool(true));
        assert!(!root_level.exists());

        // 路径穿越仍然被拒。
        let bad: Value =
            serde_json::from_str(&motion_delete_json(&model_text, "../evil.motion3.json")).unwrap();
        assert_eq!(bad["ok"], Value::Bool(false));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// VTube 导入：只映射动作类热键，其余类型丢弃；坏文件报可读错误。
    #[test]
    fn vtube_import_keeps_motion_hotkeys_and_rejects_broken_files() {
        let dir = temp_dir("vtube");
        let file = dir.join("export.vtube.json");
        std::fs::write(
            &file,
            serde_json::json!({
                "hotkeys": [
                    { "name": "挥手", "action": "TriggerAnimation", "file": "motions/挥手.motion3.json" },
                    { "name": "开网页", "action": "OpenWebsite" },
                    { "name": "无动作字段" },
                ]
            })
            .to_string(),
        )
        .unwrap();
        let (items, error) = read_vtube_hotkeys(&file.to_string_lossy());
        assert!(error.is_empty(), "不该报错：{error}");
        assert_eq!(items.len(), 1, "只留动作类：{items:?}");
        assert_eq!(items[0]["name"], json!("挥手"), "文件名应去掉目录与后缀");
        assert_eq!(items[0]["actionType"], json!("motion"));

        // 坏 JSON / 不存在的文件：条目为空 + 可读错误（不 panic）。
        let broken = dir.join("broken.vtube.json");
        std::fs::write(&broken, "{{{").unwrap();
        let (items, error) = read_vtube_hotkeys(&broken.to_string_lossy());
        assert!(items.is_empty() && !error.is_empty());
        let (items, error) = read_vtube_hotkeys("Z:/nope/none.vtube.json");
        assert!(items.is_empty() && !error.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// AI 动作桥：只认 6 种类型，`value` 非有限数就不带（JSON 里不能出现 NaN）。
    #[test]
    fn ai_action_validates_action_and_omits_nan_value() {
        let bad: Value = serde_json::from_str(&ai_action_json("artmesh", "x", 1.0)).unwrap();
        assert_eq!(bad["ok"], Value::Bool(false));
        assert!(bad["error"].as_str().unwrap().contains("artmesh"));

        let empty: Value = serde_json::from_str(&ai_action_json("motion", "  ", 0.0)).unwrap();
        assert_eq!(empty["ok"], Value::Bool(false));

        // 窗口没开：报 ok=false 但仍是合法响应（不 panic、不排队）。
        let closed: Value = serde_json::from_str(&ai_action_json("param", "ParamAngleX", 0.5))
            .unwrap();
        assert_eq!(closed["ok"], Value::Bool(false));
        assert_eq!(closed["error"], json!("桌宠窗没开"));

        // 合法类型一律被接受（ok 只表示「投出去了」，不表示真的命中了名字）。
        for action in ["auto", "hotkey", "motion", "param", "expression", "artmeshColor", "chain"] {
            let value: Value = serde_json::from_str(&ai_action_json(action, "x", f64::NAN)).unwrap();
            assert!(value.get("ok").is_some(), "{action} 应被接受：{value}");
        }
    }

    /// 参数置顶表：读 / 写 / 坏值丢弃（`lunac.params.json`）。
    #[test]
    fn params_round_trip_and_drop_broken_entries() {
        let dir = temp_dir("params-rt");
        let model = dir.join("m.model3.json");
        std::fs::write(&model, "{}").unwrap();

        assert!(read_params(&dir).is_empty(), "缺文件应是空表");

        write_params(
            &dir,
            &[
                json!({ "id": "ParamAngleX", "value": 12.0 }),
                json!({ "id": "  ", "value": 1.0 }),
                json!({ "value": 3.0 }),
            ],
        )
        .unwrap();
        let params = read_params(&dir);
        assert_eq!(params.len(), 1, "空 id / 缺 id 应被丢弃：{params:?}");
        assert_eq!(params[0]["id"], json!("ParamAngleX"));
        assert_eq!(params[0]["value"], json!(12.0));
        // 落点必须是 `lunac-live2d/lunac.params.json`（与 v1 同名）。
        assert!(dir
            .join("lunac-live2d")
            .join(SIDECAR_PARAMS)
            .is_file());

        // 坏 JSON ⇒ 空表（不 panic）。
        std::fs::write(dir.join("lunac-live2d").join(SIDECAR_PARAMS), "{{{").unwrap();
        assert!(read_params(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn side_files_migrate_from_legacy_root() {        let dir = temp_dir("side-migrate");
        let model = dir.join("m.model3.json");
        std::fs::write(&model, "{}").unwrap();
        let model_text = model.to_string_lossy().to_string();
        let legacy = dir.join("lunac.hotkeys.json");
        std::fs::write(&legacy, "{\"version\":1}").unwrap();

        let text = read_side_file(&model_text, "lunac.hotkeys.json", "热键文件")
            .unwrap()
            .unwrap();
        assert_eq!(text, "{\"version\":1}");
        // 旧位置搬走，新位置落地；再次读取仍命中同一份。
        assert!(!legacy.is_file());
        assert!(dir
            .join("lunac-live2d")
            .join("lunac.hotkeys.json")
            .is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_info_accepts_cubism4() {
        let info = model_info_from_text(
            r#"{"Version":4,"FileReferences":{"Moc":"a.moc3","Textures":["t0.png"],
                "Expressions":[{"File":"e.exp3.json","Name":"smile"}],
                "Motions":{"Idle":[{"File":"i.motion3.json"}]}}}"#,
        );
        assert!(info.ok);
        assert_eq!(info.version, 4.0);
        assert_eq!(info.textures, 1);
        assert_eq!(info.motions, 1);
        assert_eq!(info.expressions, 1);
        assert_eq!(info.expression_names, vec!["smile".to_string()]);
        assert_eq!(info.motion_groups, vec!["Idle".to_string()]);
        assert_eq!(info.reason, "Idle");
    }

    #[test]
    fn model_info_rejects_old_or_broken_definitions() {
        let old = model_info_from_text(r#"{"Version":2,"FileReferences":{"Moc":"a.moc3"}}"#);
        assert!(!old.ok);
        assert!(old.reason.contains("Cubism 4"));
        let bad = model_info_from_text("not json");
        assert!(!bad.ok);
        assert_eq!(bad.reason, "模型定义不是合法 JSON");
    }

    // ── CMD-018：缩放两位小数 / 热键归一化 / 广播分流 / 控制台数据面 ──

    #[test]
    fn round_scale_keeps_two_decimals() {
        // 滚轮连乘会攒出 1.2300000000000002 这种尾巴，必须夹到两位。
        assert_eq!(round_scale(1.2300000000000002), 1.23);
        assert_eq!(round_scale(0.1 + 0.2), 0.3);
        assert_eq!(round_scale(1.005), 1.01);
        assert_eq!(round_scale(2.0), 2.0);
        // 非有限值回落到 1（和 normalize 里的越界口径一致）。
        assert_eq!(round_scale(f64::NAN), 1.0);
        assert_eq!(round_scale(f64::INFINITY), 1.0);
    }

    #[test]
    fn normalize_persists_scale_with_two_decimals() {
        let cfg = parse_config(r#"{"scale":1.234567}"#);
        assert_eq!(cfg.scale, 1.23);
        let text = serde_json::to_string(&cfg).unwrap();
        assert!(text.contains("\"scale\":1.23"), "实际落盘：{text}");
        // 边界不受影响：0.4 / 8 两个端点仍按 clamp 保留。
        assert_eq!(parse_config(r#"{"scale":0.4}"#).scale, 0.4);
        assert_eq!(parse_config(r#"{"scale":8}"#).scale, 8.0);
    }

    #[test]
    fn hotkey_normalize_orders_modifiers_canonically() {
        assert_eq!(
            hotkey_normalize(&["shift", "ctrl"], "Numpad1").as_deref(),
            Some("Ctrl+Shift+Numpad1")
        );
        assert_eq!(
            hotkey_normalize(&["Alt", "Ctrl"], "F5").as_deref(),
            Some("Ctrl+Alt+F5")
        );
        // 主键缺失 / 只有修饰键 ⇒ 不是一条有效热键。
        assert_eq!(hotkey_normalize(&["Ctrl"], ""), None);
        assert_eq!(hotkey_normalize(&[], "Ctrl"), None);
        // 重复修饰键只留一份。
        assert_eq!(
            hotkey_normalize(&["Ctrl", "Ctrl"], "A").as_deref(),
            Some("Ctrl+A")
        );
    }

    /// CMD-063 Item 3：一次性动作不翻 `enabled`，有状态动作照旧按一下切一次。
    #[test]
    fn one_shot_hotkeys_are_not_toggled() {
        for kind in ["chat", "console", "quit"] {
            assert!(
                is_one_shot_hotkey(&json!({ "type": kind })),
                "{kind} 必须按一次性动作处理"
            );
        }
        for kind in ["expression", "param", "motion", "chain", "through", "toggleThrough"] {
            assert!(
                !is_one_shot_hotkey(&json!({ "type": kind })),
                "{kind} 是有状态开关，仍要翻 enabled"
            );
        }
        // 老配置 / 认不出 `type` 的一律当开关：不能让它们变成按了没反应的死键。
        assert!(!is_one_shot_hotkey(&json!({})));
        assert!(!is_one_shot_hotkey(&Value::Null));
        assert!(!is_one_shot_hotkey(&json!({ "type": 42 })));
    }

    #[test]
    fn normalize_hotkeys_keeps_keyless_entries_and_drops_non_objects() {
        let value = json!([
            { "name": "说话", "keys": "shift+ctrl+numpad1" },
            { "name": "还没录", "keys": "   " },
            { "name": "有开关", "keys": "Ctrl+Alt+F2", "enabled": false,
              "action": { "type": "motion", "index": 2 } },
            "不是对象"
        ]);
        let list = normalize_hotkeys(Some(&value));
        // CMD-055 Item 4：空 `keys` 的条目要**留下**（VTS 导入 / 用户新建都是这种），
        // 只有非对象条目才丢 —— 旧行为把空键位整条删掉，导入看起来「一条都没进来」。
        assert_eq!(list.len(), 3, "只有非对象条目该被丢掉");
        assert_eq!(list[0]["keys"], "Ctrl+Shift+Numpad1");
        // 用户 2026-12-01：缺 `enabled` 一律算关，不能自己就是开的。
        assert_eq!(list[0]["enabled"], Value::Bool(false), "缺省补 false");
        assert_eq!(list[1]["keys"], "", "空键位条目保留，键位为空串");
        assert_eq!(
            list[1]["enabled"],
            Value::Bool(false),
            "没有键位的条目不能默认启用（注册不了）"
        );
        assert_eq!(list[2]["enabled"], Value::Bool(false), "已有值不被覆盖");
        // action 原样保留（界面不能抹掉动作细节）。
        assert_eq!(list[2]["action"]["index"], 2);
    }

    #[test]
    fn broadcast_cursor_is_per_window_and_console_only_is_private() {
        // 用一批不大可能撞上的句柄值：队列是进程级静态，别的用例可能也往里推。
        let display_key = -9_000_001_isize;
        let console_key = -9_000_002_isize;
        drain_broadcast(display_key, false);
        drain_broadcast(console_key, true);

        let shared = json!({ "type": "apply", "marker": "shared" }).to_string();
        let private = json!({ "type": "console-state", "marker": "private" }).to_string();
        push_broadcast(false, serde_json::from_str(&shared).unwrap());
        push_broadcast(true, serde_json::from_str(&private).unwrap());

        let to_display = drain_broadcast(display_key, false);
        assert!(
            to_display.iter().any(|m| m.contains("shared")),
            "显示窗该收到共享消息"
        );
        assert!(
            !to_display.iter().any(|m| m.contains("private")),
            "控制台独享消息不许漏给显示窗"
        );

        let to_console = drain_broadcast(console_key, true);
        assert!(to_console.iter().any(|m| m.contains("shared")));
        assert!(to_console.iter().any(|m| m.contains("private")));

        // 第二次取：游标已经推到末尾，不会重复投递同一条。
        assert!(drain_broadcast(display_key, false).is_empty());
        assert!(drain_broadcast(console_key, true).is_empty());
        forget_broadcast_cursor(display_key);
        forget_broadcast_cursor(console_key);
    }

    #[test]
    fn find_model3_files_recurses_and_ignores_others() {
        let dir = temp_dir("find-model3");
        std::fs::create_dir_all(dir.join("nested/deeper")).unwrap();
        std::fs::write(dir.join("a.model3.json"), "{}").unwrap();
        std::fs::write(dir.join("nested/deeper/b.model3.json"), "{}").unwrap();
        std::fs::write(dir.join("nested/c.motion3.json"), "{}").unwrap();
        std::fs::write(dir.join("d.vtube.json"), "{}").unwrap();

        let found = find_model3_files(&dir.to_string_lossy());
        assert_eq!(found.len(), 2, "只认 *.model3.json，且要递归");
        // 排序结果稳定，`import_model_folder` 才能确定「取第一个」。
        let names: Vec<String> = found
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["a.model3.json", "b.model3.json"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_model3_files_rejects_missing_dir() {
        assert!(find_model3_files("Z:\\definitely\\not\\here").is_empty());
    }

    #[test]
    fn import_model_folder_reports_missing_json_instead_of_panicking() {
        let dir = temp_dir("import-empty");
        std::fs::write(dir.join("readme.txt"), "hi").unwrap();
        let result: Value =
            serde_json::from_str(&import_model_folder(&dir.to_string_lossy())).unwrap();
        assert_eq!(result["ok"], Value::Bool(false));
        assert_eq!(result["count"], 0);
        assert!(result["error"].as_str().unwrap().contains("model3.json"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_model_folder_rejects_non_folder() {
        let result: Value = serde_json::from_str(&import_model_folder("Z:\\nope")).unwrap();
        assert_eq!(result["ok"], Value::Bool(false));
        assert!(result["error"].as_str().unwrap().contains("不是一个文件夹"));
    }

    #[test]
    fn read_chains_and_hotkeys_tolerate_missing_files() {
        let dir = temp_dir("sidecar-missing");
        std::fs::create_dir_all(&dir).unwrap();
        // 文件不存在 ⇒ 空表，不报错（控制台显示「还没有…」）。
        assert!(read_chains(&dir).is_empty());
        assert!(read_hotkeys(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_chains_returns_steps_and_hotkeys_are_normalized() {
        let dir = temp_dir("sidecar-roundtrip");
        std::fs::create_dir_all(&dir).unwrap();
        let chains = json!({ "chains": [
            { "name": "打招呼", "steps": [
                { "group": "Lunac", "index": 0, "delayMs": 900 },
                { "group": "Lunac", "index": 1, "delayMs": 1400 }
            ] }
        ] });
        write_sidecar(&dir, SIDECAR_CHAINS, &chains.to_string()).unwrap();
        let loaded = read_chains(&dir);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0]["name"], "打招呼");
        assert_eq!(loaded[0]["steps"].as_array().unwrap().len(), 2);
        // 真的写进了 lunac-live2d/ 而不是模型根。
        assert!(dir.join("lunac-live2d").join(SIDECAR_CHAINS).is_file());

        let hotkeys = json!({ "hotkeys": [
            { "name": "打个招呼", "keys": "ctrl+numpad1" },
            { "name": "空的", "keys": "" }
        ] });
        write_sidecar(&dir, SIDECAR_HOTKEYS, &hotkeys.to_string()).unwrap();
        let loaded = read_hotkeys(&dir);
        // CMD-055 Item 4：空键位的条目也读得回来（列表里可见、可编辑，只是不注册）。
        assert_eq!(loaded.len(), 2, "空 keys 在读侧也要保留");
        assert_eq!(loaded[0]["keys"], "Ctrl+Numpad1", "读出来必须是规范化形状");
        assert_eq!(loaded[1]["keys"], "");
        assert_eq!(
            loaded[1]["enabled"],
            Value::Bool(false),
            "没有键位的条目不能默认启用"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── CMD-055：全局热键解析 / 线性动作段 / 控制台不变量 ──

    /// `parse_hotkey_combo`：能直接喂给 `RegisterHotKey` 的 `(mods, vk)`。
    ///
    /// 修饰键位：Alt=1 / Ctrl=2 / Shift=4 / Win=8，另加 0x4000（`MOD_NOREPEAT`，
    /// 抑制长按连发）。主键是 Win32 虚拟键码（字母数字 = ASCII，F1 = 0x70）。
    #[test]
    fn parse_hotkey_combo_maps_to_win32_modifiers_and_virtual_keys() {
        const NOREPEAT: u32 = 0x4000;
        assert_eq!(parse_hotkey_combo("Ctrl+Alt+1"), Some((NOREPEAT | 0x2 | 0x1, 0x31)));
        assert_eq!(parse_hotkey_combo("Shift+F2"), Some((NOREPEAT | 0x4, 0x71)));
        assert_eq!(parse_hotkey_combo("Ctrl+Shift+A"), Some((NOREPEAT | 0x2 | 0x4, 0x41)));
        // 修饰键顺序 / 大小写都不影响结果。
        assert_eq!(parse_hotkey_combo("alt+CTRL+1"), Some((NOREPEAT | 0x1 | 0x2, 0x31)));
        // Win 键 + 方向键 / 空格 / 小键盘。
        assert_eq!(parse_hotkey_combo("Win+Left"), Some((NOREPEAT | 0x8, 0x25)));
        assert_eq!(parse_hotkey_combo("Ctrl+Space"), Some((NOREPEAT | 0x2, 0x20)));
        assert_eq!(parse_hotkey_combo("Alt+Numpad1"), Some((NOREPEAT | 0x1, 0x61)));
        // 没有修饰键也认（单独一个 F5 / 字母）。
        assert_eq!(parse_hotkey_combo("F12"), Some((NOREPEAT, 0x7B)));
        // 认不出来的一律 None：不注册比注册错一个好。
        assert_eq!(parse_hotkey_combo(""), None);
        assert_eq!(parse_hotkey_combo("   "), None);
        assert_eq!(parse_hotkey_combo("Ctrl"), None, "只有修饰键不是热键");
        assert_eq!(parse_hotkey_combo("Ctrl+"), None);
        assert_eq!(parse_hotkey_combo("Ctrl+NoSuchKey"), None);
        assert_eq!(parse_hotkey_combo("Ctrl+F99"), None, "F 键只到 F24");
    }

    /// 生成的 `.motion3.json` 必须是**合法**的线性段（CMD-055 Item 4）。
    ///
    /// 段格式：`[段类型, 起点值, 起点时间, 终点时间, 终点值]`，段类型 `0.0` = Linear。
    /// 回归：写成 `1.0`（Bezier）后引擎按 5 个控制点解析、整条曲线丢弃 ——
    /// 动作「播了但模型不动」。
    #[test]
    fn generated_motion_uses_linear_segment_marker() {
        let dir = temp_dir("motion-linear");
        let model = dir.join("m.model3.json");
        std::fs::write(&model, "{}").unwrap();
        let model_text = model.to_string_lossy().to_string();
        let built: Value = serde_json::from_str(&motion_create_json(
            &model_text,
            "linear.motion3.json",
            &["ParamAngleX".to_string(), "ParamAngleZ".to_string()],
            2.0,
            20.0,
            false,
        ))
        .unwrap();
        assert_eq!(built["ok"], Value::Bool(true), "生成失败：{built}");
        let path = dir
            .join("lunac-live2d")
            .join("motions")
            .join("linear.motion3.json");
        let text = std::fs::read_to_string(&path).unwrap();
        let motion: Value = serde_json::from_str(&text).unwrap();
        let curves = motion["Curves"].as_array().expect("缺 Curves");
        assert_eq!(curves.len(), 2, "两条曲线都要写出来（Id 不能被跳过）");
        for curve in curves {
            let segments = curve["Segments"].as_array().expect("缺 Segments");
            assert_eq!(segments[0], json!(0.0), "段类型必须是 Linear(0.0)");
            // 线性段 = 段类型 + 两个关键帧的 (时间, 值)。
            assert_eq!(segments.len(), 5, "线性段只能是 5 个数：{segments:?}");
            assert_eq!(segments[3], json!(2.0), "终点时间应等于 Duration");
        }
        // Meta 的计数要和实际曲线条数一致（引擎按它预分配）。
        assert_eq!(motion["Meta"]["CurveCount"], json!(2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `ids` 为空时也要产生曲线（否则新建出来的动作是个空壳）。
    #[test]
    fn generated_motion_falls_back_to_reference_parameters() {
        let dir = temp_dir("motion-fallback-ids");
        let model = dir.join("m.model3.json");
        std::fs::write(&model, "{}").unwrap();
        let model_text = model.to_string_lossy().to_string();
        let built: Value = serde_json::from_str(&motion_create_json(
            &model_text,
            "fallback.motion3.json",
            &[],
            1.0,
            10.0,
            false,
        ))
        .unwrap();
        assert_eq!(built["ok"], Value::Bool(true), "生成失败：{built}");
        let text = std::fs::read_to_string(
            dir.join("lunac-live2d")
                .join("motions")
                .join("fallback.motion3.json"),
        )
        .unwrap();
        let motion: Value = serde_json::from_str(&text).unwrap();
        let curves = motion["Curves"].as_array().expect("缺 Curves");
        assert!(!curves.is_empty(), "空 ids 必须回落到参考参数");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 控制台页面的结构不变量（CMD-055 Item 1 / 2 / 3）。
    ///
    /// 这些是**用户能直接看到**的那几个改动点，写成断言免得后续改动悄悄退回去。
    #[test]
    fn host_html_console_invariants_for_cmd_055() {
        let html = HOST_HTML;

        // Item 1：关闭按钮里是内联 SVG，不再是「关闭」两个字。
        let close_at = html.find("id=\"consClose\"").expect("缺 #consClose");
        let close_tag = &html[close_at.saturating_sub(120)..(close_at + 320).min(html.len())];
        assert!(
            close_tag.contains("<svg") && close_tag.contains("M3 3 L11 11"),
            "关闭按钮里必须是内联 SVG 叉号"
        );
        assert!(
            !close_tag.contains(">关闭<"),
            "关闭按钮里不该再有「关闭」文字"
        );
        // 「浏览」并进「导入」：只剩一个导入按钮。
        assert!(html.contains("id=\"btnImport\""));
        assert!(!html.contains("btnPickFolder"), "浏览按钮应已合并进导入");

        // Item 2：数字框隐藏原生上下箭头；四个变换控件不再挂读数 span。
        assert!(html.contains("::-webkit-inner-spin-button"));
        assert!(html.contains("::-webkit-outer-spin-button"));
        for gone in [
            "id=\"rgScaleVal\"",
            "id=\"rgRotationVal\"",
            "id=\"rgOffsetXVal\"",
            "id=\"rgOffsetYVal\"",
        ] {
            assert!(!html.contains(gone), "{gone} 应已删除（数字框就是读数）");
        }
        // 四个控件每个都是「滑条 + 数字框」一套。
        for id in ["inScale", "inRotation", "inOffsetX", "inOffsetY"] {
            assert!(
                html.contains(&format!("id=\"{id}\"")),
                "缺数字输入框 #{id}"
            );
        }

        // Item 1：置顶 / 穿透 / 重置按钮都从控制台撤掉了（改由菜单与热键负责）。
        for gone in [
            "id=\"ckTopmost\"",
            "id=\"ckThrough\"",
            "id=\"btnResetShape\"",
            "id=\"btnResetPos\"",
        ] {
            assert!(!html.contains(gone), "{gone} 应已从控制台移除");
        }

        // Item 3：调试页只剩参数表，旧卡片（模型信息 / 表情 / 置顶列表）全部消失。
        let page_at = html.find("data-page=\"debug\"").expect("缺调试页");
        let page_end = html[page_at..]
            .find("data-page=\"hotkey\"")
            .map(|offset| page_at + offset)
            .unwrap_or(html.len());
        let page = &html[page_at..page_end];
        for gone in [
            "id=\"modelInfo\"",
            "id=\"exprWrap\"",
            "id=\"paramList\"",
            "id=\"btnPinParam\"",
            "id=\"selParam\"",
            "id=\"inParamValue\"",
        ] {
            assert!(!page.contains(gone), "调试页不该再有 {gone}");
        }
        assert!(page.contains("id=\"paramWrap\""), "调试页必须保留参数滑条容器");

        // Item 3.1 / 3.2 / 3.3：滑条填充、参数缓存、绝对定位叠放页签。
        assert!(html.contains("syncRangeFill"), "缺 syncRangeFill");
        assert!(html.contains("CONS.liveParams"), "缺 CONS.liveParams 缓存");
        assert!(html.contains("position:absolute;inset:0"), "缺绝对定位叠放页");
        assert!(html.contains("visibility:hidden"));
        assert!(
            html.contains("requestAnimationFrame(resyncDebugRanges)"),
            "切回调试页必须在下一帧重刷滑条"
        );
    }

    /// CMD-061：参数别名表 / 动作参数链的读—写—回读（两个旁挂文件各一份）。
    ///
    /// 断言对象是**文件内容**：回读同一个 `read_*` 只证明函数自洽，写到别的路径上
    /// 一样能过 —— 所以三种情况都查一遍：空文件 → 写入 → 落盘 → 回读。
    #[test]
    fn param_aliases_and_motion_chains_round_trip() {
        let dir = temp_dir("cmd061-sidecars");

        // 空目录：两张表都是空对象，且都不是错误。
        assert_eq!(read_param_aliases(&dir)["aliases"], json!({}));
        assert_eq!(read_motion_chains(&dir)["motions"], json!({}));

        // 别名：写两个、丢掉空条目、落盘到 lunac-live2d/ 下、回读一致。
        let aliases = json!({
            "aliases": {
                "ParamEyeLOpen": { "alias": "左眼睁开", "description": "0=闭眼，1=完全睁开" },
                "ParamAngleX": { "alias": "头左右" },
                "ParamEmpty": { "alias": "   ", "description": "" },
            }
        });
        write_param_aliases(&dir, &aliases).expect("写别名表");
        let path = dir.join(PET_SIDE_DIR).join(SIDECAR_PARAM_ALIASES);
        assert!(path.is_file(), "别名表必须落在 lunac-live2d/ 下");
        let on_disk: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(on_disk["aliases"]["ParamEyeLOpen"]["alias"], json!("左眼睁开"));
        assert_eq!(
            on_disk["aliases"]["ParamEyeLOpen"]["description"],
            json!("0=闭眼，1=完全睁开")
        );
        assert!(
            on_disk["aliases"].get("ParamEmpty").is_none(),
            "空别名 + 空说明的条目要丢掉"
        );
        assert!(on_disk["updatedAt"].as_u64().unwrap_or(0) > 0, "要写 updatedAt");
        let read_back = read_param_aliases(&dir);
        assert_eq!(read_back["aliases"]["ParamAngleX"]["alias"], json!("头左右"));

        // 动作参数链：按动作名索引，step 深结构原样保存。
        let chains = json!({
            "motions": {
                "nod": {
                    "loop": true,
                    "steps": [
                        {
                            "kind": "param", "paramId": "ParamAngleX", "targetValue": 30.0,
                            "durationMs": 400, "delayMs": 120, "easing": "smooth",
                            "resetAfter": true
                        },
                        {
                            "kind": "expression", "name": "smile", "enabled": true,
                            "durationMs": 0, "delayMs": 0
                        }
                    ]
                },
                "wave": { "loop": false, "steps": [] }
            }
        });
        write_motion_chains(&dir, &chains).expect("写动作参数链");
        let path = dir.join(PET_SIDE_DIR).join(SIDECAR_MOTION_CHAINS);
        assert!(path.is_file(), "参数链必须落在 lunac-live2d/ 下");
        let read_back = read_motion_chains(&dir);
        assert_eq!(read_back["motions"]["nod"]["loop"], json!(true));
        assert_eq!(read_back["motions"]["nod"]["steps"][0]["easing"], json!("smooth"));
        assert_eq!(read_back["motions"]["nod"]["steps"][0]["resetAfter"], json!(true));
        assert_eq!(read_back["motions"]["nod"]["steps"][1]["kind"], json!("expression"));
        assert_eq!(read_back["motions"]["wave"]["steps"], json!([]));

        // 旧 sidecar 被写坏：不许 panic，也不许影响已经落盘的单文件
        // （修复 4 之后 `lunac.pet.json` 的 `motionChains` 才是权威读源）。
        std::fs::write(dir.join(PET_SIDE_DIR).join(SIDECAR_MOTION_CHAINS), "{{{").unwrap();
        assert_eq!(
            read_motion_chains(&dir)["motions"]["nod"]["loop"],
            json!(true),
            "单文件里的参数链不受旧 sidecar 损坏影响"
        );
        // 全新目录里只有一份坏 sidecar ⇒ 空表（不报错、不 panic）。
        let fresh = temp_dir("cmd061-motion-chains-corrupt");
        std::fs::create_dir_all(fresh.join(PET_SIDE_DIR)).unwrap();
        std::fs::write(fresh.join(PET_SIDE_DIR).join(SIDECAR_MOTION_CHAINS), "{{{").unwrap();
        assert_eq!(read_motion_chains(&fresh)["motions"], json!({}));
        let _ = std::fs::remove_dir_all(&fresh);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CMD-061 Item 1 / 2 / 3 / 4：动作页与控制台的结构不变量。
    ///
    /// 删掉的那些控件是**必须消失**的（否则「工具栏瘦身」等于没做），
    /// 四个弹层与两条 save 消息是**必须存在**的（否则页面点了没反应）。
    #[test]
    fn host_html_cmd_061_invariants() {
        let html = HOST_HTML;
        for gone in [
            "id=\"btnResetMotions\"",
            "id=\"ckMotionPhysics\"",
            "id=\"btnPlayMotion\"",
            "id=\"btnStopMotion\"",
            "id=\"btnRenameMotion\"",
            "id=\"btnDeleteMotion\"",
            "id=\"ckLoopMotion\"",
        ] {
            assert!(!html.contains(gone), "{gone} 必须从动作页删掉（CMD-061 Item 1/2）");
        }
        for kept in [
            "id=\"motionCreateModal\"",
            "id=\"motionEditModal\"",
            "id=\"chainEditModal\"",
            "id=\"paramAliasModal\"",
            "id=\"btnOpenMotionCreate\"",
            "id=\"btnOpenChainCreate\"",
            "id=\"motionStepList\"",
            "id=\"chainSteps\"",
            "id=\"inAliasName\"",
            "id=\"inAliasDesc\"",
        ] {
            assert!(html.contains(kept), "缺 {kept}（CMD-061）");
        }
        // 两条新的控制台消息 + 显示窗的链播放。
        for needle in [
            "param-aliases-save",
            "motion-chains-save",
            "function playMotionChain",
            "function playMotionEntry",
            "function motionChainOf",
            "function openMotionEdit",
            "function openChainEdit",
            "function openParamAlias",
            "requestAnimationFrame(frame)",
        ] {
            assert!(html.contains(needle), "缺 {needle}");
        }
        // 物理参数不再由页面决定（pet.rs 侧缺省就是 true）。
        assert!(
            html.contains("includePhysics: true"),
            "新建动作必须恒定带上物理参数"
        );
    }

    /// CMD-055 Item 4：显示窗专有的消息监听必须被 `IS_CONSOLE` 挡住，
    /// 「停止动作」不许再摸不存在的 `motionManager`。
    #[test]
    fn host_html_display_only_paths_are_gated() {
        let html = HOST_HTML;
        let listener = html
            .find("window.chrome.webview.addEventListener('message'")
            .expect("缺消息监听器");
        // host.html 是中文文案：固定字节窗口会切在多字节字符中间 panic，
        // 所以从窗口末端往前退到最近的字符边界再切。
        let head_end = (listener..(listener + 400).min(html.len()))
            .rev()
            .find(|i| html.is_char_boundary(*i))
            .unwrap_or(listener);
        let head = &html[listener..head_end];
        assert!(
            head.contains("if (IS_CONSOLE) return;"),
            "显示窗监听器开头必须有 IS_CONSOLE 闸"
        );
        assert!(
            !html.contains("handle.motionManager)") && !html.contains("handle.motionManager."),
            "引擎没有导出 motionManager，停动作必须走 stopChain"
        );
        assert!(html.contains("stopChain"), "缺 stopChain 调用");
        assert!(html.contains("playChain"), "缺 playChain 调用");
        assert!(
            html.contains("onMotionProgress"),
            "mountLive2D 要接上动作进度回执"
        );
        assert!(
            html.contains("reloadPending"),
            "动作清单变化后要能强制重挂模型"
        );
    }

    #[test]
    fn read_chains_ignores_corrupt_json() {
        let dir = temp_dir("sidecar-corrupt");
        std::fs::create_dir_all(dir.join("lunac-live2d")).unwrap();
        std::fs::write(dir.join("lunac-live2d").join(SIDECAR_CHAINS), "{{{").unwrap();
        assert!(read_chains(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── 修复 4：热键 / 动作链统一读写单文件 `<模型目录>/lunac.pet.json` ──────────

    /// 打开一个**已有**模型目录（带 `*.vtube.json` + 旧 sidecar、还没有 `lunac.pet.json`）：
    /// 只调读入口就该自动扫描、合并并落盘 `lunac.pet.json` —— 不需要重新走一遍导入流程。
    #[test]
    fn reads_auto_migrate_legacy_sidecars_into_model_pet_file() {
        let dir = temp_dir("model-pet-migrate");
        std::fs::create_dir_all(dir.join(PET_SIDE_DIR)).unwrap();
        // VTS 热键表（PascalCase 导出）
        std::fs::write(
            dir.join("keys.vtube.json"),
            json!({ "Hotkeys": [ {
                "Name": "挥手",
                "Action": "TriggerAnimation",
                "File": "motions/挥手.motion3.json",
                "Triggers": { "Trigger1": "LeftControl", "Trigger2": "Key1" }
            } ] })
            .to_string(),
        )
        .unwrap();
        // 旧动作链
        write_sidecar(
            &dir,
            SIDECAR_CHAINS,
            &json!({ "chains": [ { "name": "打招呼", "steps": [] } ] }).to_string(),
        )
        .unwrap();
        // 旧动作参数链
        std::fs::write(
            dir.join(PET_SIDE_DIR).join(SIDECAR_MOTION_CHAINS),
            json!({ "motions": { "nod": { "loop": true, "steps": [] } }, "updatedAt": 7 })
                .to_string(),
        )
        .unwrap();
        assert!(
            !dir.join(MODEL_PET_FILE).is_file(),
            "起点没有 lunac.pet.json（模拟打开一个老模型目录）"
        );

        let chains = read_chains(&dir);
        assert_eq!(chains.len(), 1, "旧 lunac.chains.json 要自动并进来");
        assert_eq!(chains[0]["name"], json!("打招呼"));
        let motion = read_motion_chains(&dir);
        assert_eq!(motion["motions"]["nod"]["loop"], json!(true));
        let hotkeys = read_hotkeys(&dir);
        assert_eq!(hotkeys.len(), 1, "*.vtube.json 的热键要自动并进来：{hotkeys:?}");
        assert_eq!(hotkeys[0]["keys"], json!("Ctrl+1"));

        // 三段都真的落进了单文件。
        let path = dir.join(MODEL_PET_FILE);
        assert!(path.is_file(), "读入口必须自动生成 lunac.pet.json");
        let pet: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(pet["hotkeys"][0]["keys"], json!("Ctrl+1"));
        assert_eq!(pet["chains"][0]["name"], json!("打招呼"));
        assert_eq!(pet["motionChains"]["motions"]["nod"]["loop"], json!(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 旧 `lunac.ui.json` 的 `idleMotions` 也要并进单文件；`read_side_json` 必须直读
    /// `lunac.pet.json`（旧热键侧车停在空表时也不许把热键读丢）。
    #[test]
    fn idle_motions_migrate_and_read_side_json_prefers_model_pet_file() {
        let dir = temp_dir("model-pet-idle");
        std::fs::create_dir_all(dir.join(PET_SIDE_DIR)).unwrap();
        let model = dir.join("m.model3.json");
        std::fs::write(&model, r#"{"Version":3,"FileReferences":{}}"#).unwrap();
        write_sidecar(
            &dir,
            SIDECAR_UI,
            &json!({ "idleMotions": ["wave", "idle"] }).to_string(),
        )
        .unwrap();
        write_sidecar(&dir, SIDECAR_HOTKEYS, r#"{"hotkeys":[]}"#).unwrap();
        write_model_pet(
            &dir,
            &json!({ "hotkeys": [
                { "id": "hk-1", "keys": "Ctrl+Alt+1", "actionType": "motion", "name": "wave", "enabled": true },
                { "id": "hk-2", "keys": "Ctrl+Alt+2", "actionType": "chat", "name": "", "enabled": false }
            ] }),
        )
        .unwrap();

        assert_eq!(
            idle_motions(&model.to_string_lossy()),
            vec!["wave".to_string(), "idle".to_string()]
        );
        let pet = read_model_pet(&dir);
        assert_eq!(
            pet["idleMotions"],
            json!(["wave", "idle"]),
            "旧 lunac.ui.json 的 idleMotions 要并进单文件：{pet}"
        );

        let raw = read_side_json(&model.to_string_lossy(), "hotkeys");
        let value: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(value["ok"], json!(true), "{value}");
        let text: Value = serde_json::from_str(value["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            text["hotkeys"].as_array().map(Vec::len),
            Some(2),
            "read_side_json 必须读 lunac.pet.json，不许读空的旧侧车：{value}"
        );
        assert_eq!(text["hotkeys"][0]["keys"], json!("Ctrl+Alt+1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 写热键 / 动作链 / 动作参数链都必须同步落盘 `lunac.pet.json`；
    /// 清空成 `[]` 之后，就算旧 sidecar 被写回旧内容也**绝不复活**。
    #[test]
    fn writes_land_in_model_pet_file_and_clearing_never_resurrects_sidecars() {
        let dir = temp_dir("model-pet-writes");
        std::fs::create_dir_all(dir.join(PET_SIDE_DIR)).unwrap();
        std::fs::write(
            dir.join("keys.vtube.json"),
            json!({ "Hotkeys": [ {
                "Name": "挥手",
                "Action": "TriggerAnimation",
                "File": "motions/a.motion3.json",
                "Triggers": { "Trigger1": "LeftControl", "Trigger2": "Key1" }
            } ] })
            .to_string(),
        )
        .unwrap();

        // ① 写热键（public 入口：vtube 导入）⇒ `hotkeys` 必须进 lunac.pet.json。
        assert_eq!(import_hotkeys_from_folder(&dir), 1);
        let pet = read_model_pet(&dir);
        assert_eq!(
            pet["hotkeys"][0]["keys"],
            json!("Ctrl+1"),
            "热键必须落进 lunac.pet.json：{pet}"
        );
        // 整表开关也要落盘（它是最常走的写入口）。
        assert!(set_all_hotkeys_enabled(&dir, true).is_ok());
        let pet = read_model_pet(&dir);
        assert_eq!(pet["hotkeys"][0]["enabled"], json!(true), "开关要进单文件");

        // ② 动作链 / 动作参数链
        write_chains(&dir, &[json!({ "name": "新链", "steps": [] })]).unwrap();
        write_motion_chains(
            &dir,
            &json!({ "motions": { "nod": { "loop": true, "steps": [] } } }),
        )
        .unwrap();
        let pet = read_model_pet(&dir);
        assert_eq!(pet["chains"][0]["name"], json!("新链"), "动作链要进单文件：{pet}");
        assert_eq!(
            pet["motionChains"]["motions"]["nod"]["loop"],
            json!(true),
            "动作参数链要进单文件：{pet}"
        );
        assert_eq!(read_chains(&dir)[0]["name"], json!("新链"));
        assert_eq!(read_motion_chains(&dir)["motions"]["nod"]["loop"], json!(true));

        // ③ 全部清空成 `[]` / `{}`
        std::fs::remove_file(dir.join("keys.vtube.json")).unwrap();
        assert_eq!(import_hotkeys_from_folder(&dir), 0);
        write_chains(&dir, &[]).unwrap();
        write_motion_chains(&dir, &json!({ "motions": {} })).unwrap();

        // 旧 sidecar 再被外部工具写回旧内容：pet.json 里已经有这一键 ⇒ 一律不复活。
        write_sidecar(
            &dir,
            SIDECAR_CHAINS,
            &json!({ "chains": [ { "name": "外部写回的旧链", "steps": [] } ] }).to_string(),
        )
        .unwrap();
        write_sidecar(
            &dir,
            SIDECAR_HOTKEYS,
            &json!({ "hotkeys": [ { "id": "zombie", "name": "僵尸热键", "keys": "Ctrl+F9" } ] })
                .to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join(PET_SIDE_DIR).join(SIDECAR_MOTION_CHAINS),
            json!({ "motions": { "zombie": { "loop": true, "steps": [] } }, "updatedAt": 9 })
                .to_string(),
        )
        .unwrap();

        assert!(read_chains(&dir).is_empty(), "清空成 [] 不许复活 lunac.chains.json");
        assert!(read_hotkeys(&dir).is_empty(), "清空成 [] 不许复活 lunac.hotkeys.json");
        assert_eq!(
            read_motion_chains(&dir)["motions"],
            json!({}),
            "清空成 {{}} 不许复活 lunac.motion-chains.json"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn console_page_url_carries_console_mode() {
        // 控制台复用同一个页面，靠 query 分流 —— 地址变了页面就起不来面板。
        assert!(CONSOLE_PAGE_URL.starts_with(HOST_PAGE_URL));
        assert!(CONSOLE_PAGE_URL.contains("mode=console"));
        // 宿主 `serve()` 只按路径匹配，query 必须被剥掉，否则 host.html 404。
        let path = CONSOLE_PAGE_URL
            .strip_prefix(HOST_ORIGIN)
            .unwrap()
            .split(['?', '#'])
            .next()
            .unwrap();
        assert_eq!(path, "/host.html");
    }

    #[test]
    fn host_html_contains_console_pieces() {
        // 页面是编译期常量，这几块缺任何一个控制台都会残废：面板容器、模式分流、
        // 自定义下拉、滑动开关、气泡四件套、动作链播放器。
        for needle in [
            "id=\"console\"",
            "mode=console",
            "pet-select",
            "settings-toggle",
            "say-delta",
            "say-error",
            "playChain",
            "keysFromEvent",
            "console-ready",
            "import-model-dir",
            "hotkeys-save",
            "chains-play",
        ] {
            assert!(HOST_HTML.contains(needle), "HOST_HTML 缺了 {needle}");
        }
        // 原生控件与 emoji 都不许出现（页面统一自绘）。
        assert!(!HOST_HTML.contains("<select"), "不许用原生 select");
    }

    /// CMD-060 Item 2 / 5：热键页只留一个「新增热键」入口 + 弹层，三个旧按钮全删。
    #[test]
    fn host_html_hotkey_page_drops_legacy_buttons() {
        assert!(
            HOST_HTML.contains("id=\"btnOpenHotkeyModal\""),
            "热键页要留「新增热键」入口"
        );
        assert!(HOST_HTML.contains("id=\"hotkeyModal\""), "新增热键要走独立弹层");
        assert!(HOST_HTML.contains("id=\"btnHotkeyModalAdd\""));
        for gone in [
            "id=\"btnImportVtube\"",
            "id=\"btnTestHotkey\"",
            "id=\"btnResetHotkeys\"",
            // 「保存」也删掉了：录到 / 改完即时落盘。
            "id=\"btnSaveHotkeys\"",
        ] {
            assert!(!HOST_HTML.contains(gone), "{gone} 应当已经删掉");
        }
    }

    /// CMD-060 Item 3 / 4：开关挡冒泡、下拉菜单用 fixed 定位摆位。
    #[test]
    fn host_html_toggle_and_dropdown_are_fixed() {
        // 开关的 label / input 都 stopPropagation，否则 row 的 click 会把列表重铺。
        assert!(HOST_HTML.contains("toggle.addEventListener('click'"));
        assert!(HOST_HTML.contains("cb.addEventListener('click'"));
        // 菜单靠 placePetSelect 按 rect 摆，CSS 里 expand 时改成 position:fixed。
        assert!(HOST_HTML.contains("function placePetSelect"));
        assert!(HOST_HTML.contains("placePetSelect(sel)"));
        assert!(HOST_HTML.contains("placePetSelect(kind)"));
        assert!(HOST_HTML.contains(".pet-select.open .pet-select-menu{position:fixed"));
    }

    /// CMD-060 Item 7：语音页要有一键下载 + 取消 + 手动入口，并且接的是
    /// `voice-download*` 三条消息。
    #[test]
    fn host_html_voice_page_has_download_controls() {
        for needle in [
            "id=\"btnVoiceDownload\"",
            "id=\"btnVoiceDownloadCancel\"",
            "id=\"btnVoiceGithub\"",
            "id=\"btnVoiceHf\"",
            "id=\"voiceModelState\"",
            "voice-download-progress",
            "voice-download-done",
            "voice-download-cancel",
            "voice-open-url",
        ] {
            assert!(HOST_HTML.contains(needle), "HOST_HTML 缺了 {needle}");
        }
    }

    #[test]
    fn dir_listing_exposes_folders_models_and_quick_access() {
        // 应用内选择器靠这个 JSON 渲染中栏：子目录、模型标记、模型文件名都要在，
        // 顺序按名字小写排（和页面里的展示一致）。
        let root = temp_dir("picker-list");
        std::fs::create_dir_all(root.join("b-model")).unwrap();
        std::fs::create_dir_all(root.join("A-plain")).unwrap();
        std::fs::write(root.join("b-model").join("Cat.model3.json"), "{}").unwrap();
        std::fs::write(root.join("b-model").join("tex.png"), "x").unwrap();
        std::fs::write(root.join("Top.model3.json"), "{}").unwrap();
        std::fs::write(root.join("readme.txt"), "x").unwrap();

        let value: Value =
            serde_json::from_str(&list_dir_json(&root.to_string_lossy())).unwrap();
        assert_eq!(value["type"], "dir-list");
        assert_eq!(value["ok"], true);
        assert_eq!(
            value["path"].as_str().unwrap().to_lowercase(),
            root.to_string_lossy().to_lowercase()
        );
        let names: Vec<&str> = value["dirs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["A-plain", "b-model"], "子目录按名字排序，只列目录");
        let model_dir = value["dirs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == "b-model")
            .unwrap();
        assert_eq!(model_dir["hasModel"], true);
        assert_eq!(model_dir["itemCount"], 2);
        let plain_dir = value["dirs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == "A-plain")
            .unwrap();
        assert_eq!(plain_dir["hasModel"], false);
        // 当前目录自己的 *.model3.json 单列出来，txt 不算。
        assert_eq!(value["models"], json!(["Top.model3.json"]));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn host_html_has_in_app_picker_and_no_native_dir_dialog() {
        // 应用内选择器的骨架必须在页面里：容器、入口、列表/预览/确认、目录消息。
        for needle in [
            "id=\"picker\"",
            "id=\"pkSide\"",
            "id=\"pkList\"",
            "id=\"pkPreview\"",
            "id=\"pkPath\"",
            "id=\"pkSearch\"",
            // CMD-055 Item 1：「浏览」并进「导入」了，入口只剩一个 btnImport。
            "btnImport",
            "pkOpen(",
            "选择此文件夹",
            "'list-dir'",
            "dir-list",
        ] {
            assert!(HOST_HTML.contains(needle), "HOST_HTML 缺了 {needle}");
        }
        // 原生系统选目录框已经废弃：`list-dir` 只走 list_dir_json。
        let source = include_str!("pet.rs");
        assert!(
            !source.contains("pick_dir_with_title(\"选择桌宠模型文件夹\")"),
            "pet.rs 还在弹原生选目录框"
        );
        assert!(!HOST_HTML.contains("<select"), "不许用原生 select");
    }

    #[test]
    fn list_dir_json_reports_bad_path_without_panicking() {
        // 不存在的路径：不能 panic，要么回落到可用目录（ok:true），要么如实报错。
        let missing = std::env::temp_dir().join(format!(
            "lunac-pet-picker-missing-{}",
            std::process::id()
        ));
        let value: Value =
            serde_json::from_str(&list_dir_json(&missing.to_string_lossy())).unwrap();
        assert_eq!(value["type"], "dir-list");
        assert!(value["dirs"].is_array());
        assert!(value["quick"].is_array());
        assert!(value["drives"].is_array());
        if value["ok"] == Value::Bool(true) {
            // 回落到主目录 / 模型目录时，path 必须是真实存在的目录。
            let path = value["path"].as_str().unwrap();
            assert!(std::path::Path::new(path).is_dir(), "回落目录必须真实存在");
        } else {
            assert!(!value["error"].as_str().unwrap_or_default().is_empty());
        }
        // 空路径同样不许 panic。
        let empty: Value = serde_json::from_str(&list_dir_json("")).unwrap();
        assert_eq!(empty["type"], "dir-list");
    }

    #[test]
    fn hex_roundtrip_handles_chinese_paths() {
        let path = "C:\\用户\\模型\\x.model3.json";
        let hex = hex_encode(path.as_bytes());
        assert_eq!(decode_fs_path(&hex).unwrap(), std::path::PathBuf::from(path));
        assert!(hex_decode("abc").is_none());
        assert!(hex_decode("zz").is_none());
    }

    #[test]
    fn allowed_paths_are_limited_to_the_current_shape() {
        let cfg = parse_config(r#"{"model":"C:/models/cat/x.model3.json"}"#);
        assert!(path_allowed(&cfg, std::path::Path::new("C:/models/cat/x.model3.json")));
        assert!(path_allowed(&cfg, std::path::Path::new("C:/models/cat/textures/t0.png")));
        assert!(!path_allowed(&cfg, std::path::Path::new("C:/models/other/t0.png")));
        assert!(!path_allowed(&cfg, std::path::Path::new("C:/Windows/win.ini")));

        let image = parse_config(r#"{"image":"C:/pics/pet.gif"}"#);
        assert!(path_allowed(&image, std::path::Path::new("C:/pics/pet.gif")));
        assert!(!path_allowed(&image, std::path::Path::new("C:/pics/other.gif")));
    }

    /// CMD-023（P0-1）：`/fs/` 只认「词法上在形象目录内 + 不含 `..`」的路径。
    #[test]
    fn fs_paths_with_parent_dir_are_rejected() {
        let cfg = parse_config(r#"{"model":"C:\\models\\cat\\x.model3.json"}"#);
        // 词法上「看着在 models\cat 里」，实际指到 config\ai.json。
        let evil = std::path::Path::new("C:\\models\\cat\\..\\..\\..\\config\\ai.json");
        assert!(has_parent_dir(evil));
        assert!(
            !path_allowed(&cfg, evil),
            "含 .. 的路径必须被拒（哪怕词法前缀在模型目录内）"
        );
        // 相反方向同样要杀掉：先出去再回来。
        assert!(!path_allowed(
            &cfg,
            std::path::Path::new("C:\\models\\cat\\..\\cat\\x.model3.json")
        ));
        // 图片模式同理。
        let image = parse_config(r#"{"image":"C:\\pics\\pet.gif"}"#);
        assert!(!path_allowed(
            &image,
            std::path::Path::new("C:\\pics\\..\\config\\ai.json")
        ));
        // 正常路径不受影响。
        assert!(path_allowed(&cfg, std::path::Path::new("C:\\models\\cat\\textures\\t0.png")));
    }

    /// `/fs/<hex>` 的十六进制解码层同样拦 `..`：解出来是 URL 输入，不是用户手选路径。
    #[test]
    fn decode_fs_path_rejects_parent_dir() {
        let evil = hex_encode(b"C:\\models\\cat\\..\\..\\..\\config\\ai.json");
        assert!(decode_fs_path(&evil).is_none(), "解码层就要拒掉 ..");
        let ok = hex_encode(b"C:\\models\\cat\\x.model3.json");
        assert_eq!(
            decode_fs_path(&ok).unwrap(),
            std::path::PathBuf::from("C:\\models\\cat\\x.model3.json")
        );
    }

    /// CMD-062 Item 4：右键菜单搬到宿主侧的 Win32 原生弹出菜单。
    #[test]
    fn host_html_context_menu_is_native() {
        // 页面只负责「用户按了右键」这一个事实：菜单本体在 pet.rs 里用
        // `TrackPopupMenuEx` 画，落在窗口坐标系里，贴边也不会被桌宠窗裁掉。
        assert!(
            HOST_HTML.contains("post({ type: 'context-menu' })"),
            "右键必须发 context-menu 给宿主"
        );
        assert!(
            !HOST_HTML.contains("id=\"menu\""),
            "页面内自绘菜单必须下线（会被窗口边界裁掉）"
        );
        for gone in [
            "data-act=\"console\"",
            "data-act=\"model-menu\"",
            "data-act=\"topmost\"",
            "data-act=\"through\"",
            "data-act=\"reset-shape\"",
            "data-act=\"reset-pos\"",
            "data-act=\"proactive\"",
            "data-act=\"reload-model\"",
            "data-act=\"change-model\"",
            "data-act=\"quit\"",
        ] {
            assert!(!HOST_HTML.contains(gone), "HTML 菜单项必须删掉：{gone}");
        }
        // ZipVoice 已经整条下线（pet_voice 只认 gpt_sovits）：页面上不许再出现。
        assert!(!HOST_HTML.contains("zipvoice"), "ZipVoice 残留必须清掉");
        assert!(!HOST_HTML.contains("ZipVoice"), "ZipVoice 残留必须清掉");
    }

    /// CMD-062 Item 1：主动页只剩一个开关，旧的「定时器 / 配额 / 抓屏」控件必须全下线。
    #[test]
    fn host_html_proactive_page_is_event_driven() {
        // 唯一控件：一个自动保存的开关。
        assert!(HOST_HTML.contains("id=\"ckProactive\""), "缺了主动反应开关");
        assert!(
            HOST_HTML.contains("type: 'proactive-set', patch: { enabled: $('ckProactive').checked }"),
            "开关必须在 change 时自动保存"
        );
        // 旧控件全部下线：留着就是「改了也不生效」的死界面。
        for gone in [
            "id=\"inInterval\"",
            "id=\"inDailyCap\"",
            "id=\"inPoll\"",
            "id=\"inGap\"",
            "id=\"inDiff\"",
            "id=\"ckScreenWatch\"",
            "id=\"btnSaveProactive\"",
            "id=\"btnLookScreen\"",
            "id=\"proactiveQuota\"",
        ] {
            assert!(!HOST_HTML.contains(gone), "旧主动页控件必须删掉：{gone}");
        }
        // `#ckProactive` 只许出现在主动页那一处（重复 id 会让回填写到错的那个）。
        assert_eq!(
            HOST_HTML.matches("id=\"ckProactive\"").count(),
            1,
            "#ckProactive 只能有一个"
        );
    }

    /// CMD-062 Item 3 / 5：热键开关、表情分层、鼠标侧键这些契约要在页面里。
    #[test]
    fn host_html_cmd_062_invariants() {
        // 热键开关要真的通知宿主（只存盘不改效果 = 点了没反应）。
        // 用户 2026-12-01：开关发的是**单条补丁**（整表覆盖会互相抹掉），
        // 效果仍由宿主回投的 `hotkey-toggle` 落地。
        assert!(HOST_HTML.contains("type: 'hotkeys-set-enabled'"));
        assert!(
            HOST_HTML.contains("m.type === 'hotkey-toggle'"),
            "显示窗还要认这条"
        );
        // 开关默认关：缺 `enabled` 不能显示成开。
        assert!(HOST_HTML.contains("cb.checked = hk.enabled === true"));
        assert!(HOST_HTML.contains("idleMotions: c.idleMotions || []"));
        // 独立 `*.exp3.json` 要传进引擎，否则表情列表点一半是空的。
        assert!(HOST_HTML.contains("extraExpressions: c.extraExpressions || []"));
        // `motion` / `chain` 的「关」必须停链，而不是调引擎里根本不存在的接口。
        assert!(
            !HOST_HTML.contains("handle.stopAllMotions"),
            "引擎没有该接口，调用会被 try 吃掉 = 停止没反应"
        );
        assert!(HOST_HTML.contains("handle.stopChain()"));
        // 选择器：刷新是 SVG 图标、没有「上一级」按钮、鼠标侧键要走后退 / 前进。
        assert!(HOST_HTML.contains("id=\"pkRefresh\""));
        assert!(!HOST_HTML.contains("id=\"pkUp\""), "#pkUp 必须删掉");
        assert!(HOST_HTML.contains("ev.button !== 3 && ev.button !== 4"));
        assert!(HOST_HTML.contains("ev.key === 'F5'"));
        // 两条 `applyModel` 的 catch 都要带过期守卫，否则旧失败会藏掉新模型。
        assert!(
            HOST_HTML.matches("if (token !== applySeq) return;").count() >= 3,
            "applyModel 的 catch 要带过期守卫"
        );
    }

    /// 用户 2026-12-03：「进入时之前开着的状态」要真的生效。
    ///
    /// 盘上 `enabled: true` 的条目只解决「开关显示成开」，效果还得显示窗在模型
    /// 挂上之后自己套回去（宿主没有引擎）。三处契约缺一不可：
    /// ① `apply.config` 带 `hotkeys` 进 `CONS`；② 模型挂载收尾调 `resumeEnabledHotkeys`；
    /// ③ 恢复只认显式 `enabled === true`，且只补有持久残留的表情 / 参数。
    #[test]
    fn host_html_resumes_enabled_hotkeys_on_mount() {
        assert!(
            HOST_HTML.contains("if (Array.isArray(incoming.hotkeys)) CONS.hotkeys = incoming.hotkeys;"),
            "显示窗要从 apply.config 收下热键表"
        );
        assert!(
            HOST_HTML.contains("resumeEnabledHotkeys();"),
            "模型挂上后要恢复开着的热键效果"
        );
        let body = HOST_HTML
            .split("function resumeEnabledHotkeys()")
            .nth(1)
            .expect("缺 resumeEnabledHotkeys 实现");
        let body = &body[..body.find("\nfunction ").unwrap_or(body.len())];
        assert!(
            body.contains("if (hk.enabled !== true) continue;"),
            "恢复口径必须与控制台 / AI 点播一致：只有显式 true 才算开"
        );
        assert!(
            body.contains("applyHotkeyExpression"),
            "表情热键要走分层恢复（否则第二条把第一条顶掉）"
        );
        assert!(
            !body.contains("'motion'") && !body.contains("'chain'"),
            "动作 / 动作链是瞬时事件，重开时不许替用户重放"
        );
    }

    /// 用户 2026-12-02：同时打开两条**表情**热键，第一条不能被顶掉。
    ///
    /// 根因是显示窗拿不到 `extraExpressions`（只有控制台分支写 `CONS.config`），
    /// 每条表情热键都退回整模 `setExpression` —— 引擎的表达式是互斥的，开第二个
    /// 就顶掉第一个。修法：显示窗留一份配置 + 按名字解析 `*.exp3.json` 绝对路径，
    /// 落地仍走分层 `setExpressionLayer`。
    #[test]
    fn host_html_expression_hotkeys_stack_on_layers() {
        // 显示窗也要留配置（`extraExpressions` 只在这份配置里）。
        assert!(
            HOST_HTML.contains("CONS.config = incoming;"),
            "显示窗必须缓存 apply 带来的配置"
        );
        // 名字 → 绝对路径的解析（model3.json 相对路径要拼模型目录）。
        assert!(HOST_HTML.contains("function resolveExpressionFile("));
        assert!(HOST_HTML.contains("function modelDir("));
        // 层键按热键名区分，两条表情热键才能同时挂着。
        assert!(
            HOST_HTML.contains("var key = 'hk:' + name;"),
            "层键必须按热键名区分"
        );
        // `hotkey-run`（AI 点播 / 试一下）也要走分层，不能退回整模表情。
        assert!(HOST_HTML.contains("// 与开关同一路径：按层叠加"));
        // 引擎实例换掉后登记表必须清空，否则「关」摘不到真正的层。
        assert!(HOST_HTML.contains("hotkeyExprLayers = {};"));
        assert!(HOST_HTML.contains("hotkeyExprSeq = {};"));
        // 关掉时要先作废在途 fetch，慢回来的结果不许把表情重新糊上。
        assert!(HOST_HTML.contains("hotkeyExprSeq[layerName] = (hotkeyExprSeq[layerName] || 0) + 1;"));
    }

    /// CMD-062 Item 1：DND 判定要认「全屏 / 游戏 / 演示 / 录制」这几种系统状态。
    #[test]
    fn is_fullscreen_or_dnd_compiles_and_is_callable() {
        // 纯调用：无头会话里 `SHQueryUserNotificationState` 可能失败，那也只是 false。
        let _ = is_fullscreen_or_dnd();
    }

    /// CMD-062 Item 1：主动反应的提示词按触发原因分语气，且都不泄露「我是定时器」。
    #[test]
    fn proactive_prompt_matches_trigger_reason() {
        for reason in ["switch", "idle-return", "manual"] {
            let prompt = proactive_prompt(reason);
            assert!(!prompt.trim().is_empty(), "{reason} 的提示词不能为空");
            assert!(!prompt.contains("定时"), "不许把内部触发机制写进提示词");
        }
        assert!(proactive_prompt("idle-return").contains("回来"));
        assert!(proactive_prompt("switch").contains("应用"));
    }

    /// CMD-062 Item 1：退避只能落在 5..40 分钟之间（翻倍 / 封顶 / 有人理就复位）。
    #[test]
    fn proactive_cooldown_backoff_is_bounded() {
        if let Ok(mut slot) = PROACTIVE_COOLDOWN_MS.lock() {
            *slot = PROACTIVE_BASE_COOLDOWN_MS;
        }
        assert_eq!(proactive_cooldown_ms(), 5 * 60 * 1000);
        grow_proactive_cooldown();
        assert_eq!(proactive_cooldown_ms(), 10 * 60 * 1000);
        grow_proactive_cooldown();
        grow_proactive_cooldown();
        grow_proactive_cooldown();
        // 已到封顶：再怎么翻倍也不能超过 40 分钟。
        assert_eq!(proactive_cooldown_ms(), 40 * 60 * 1000);
        mark_proactive_interaction();
        assert_eq!(proactive_cooldown_ms(), 5 * 60 * 1000);
    }

    /// CMD-062 Item 3：`idleMotions` 必须发**完整路径**，引擎才能按路径查到下标。
    #[test]
    fn idle_motion_files_are_absolute_paths() {
        let dir = std::env::temp_dir().join(format!("lunac-idle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(PET_SIDE_DIR)).unwrap();
        // 造两个动作文件 + 一份旁挂清单（只存名字）。
        for name in ["wave", "idle"] {
            std::fs::write(
                dir.join(format!("{name}.motion3.json")),
                r#"{"Version":3,"FileReferences":{"Curves":[]}}"#,
            )
            .unwrap();
        }
        let model = dir.join("m.model3.json");
        std::fs::write(&model, r#"{"Version":3,"FileReferences":{}}"#).unwrap();
        write_sidecar(
            &dir,
            SIDECAR_UI,
            &json!({ "idleMotions": ["wave", "missing"] }).to_string(),
        )
        .unwrap();

        let files = idle_motion_files(&model.to_string_lossy());
        // 只有能对上文件的那条留下（`missing` 找不到就丢掉）。
        assert_eq!(files.len(), 1, "应该只解析出 wave 一条：{files:?}");
        let file = files[0].get("file").and_then(Value::as_str).unwrap();
        assert!(
            file.ends_with("wave.motion3.json"),
            "必须发完整路径，实际是 {file}"
        );
        assert!(
            std::path::Path::new(file).is_absolute(),
            "路径必须是绝对路径（引擎按下标表查）：{file}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CMD-062 Item 4：原生菜单必须是那 6 条顶层项（「调整模型」带 4 项子菜单）。
    ///
    /// 这是菜单与宿主之间唯一的契约：少一条，用户就少一个入口。只在 windows 上编，
    /// 因为菜单构造代码本身在 `windows_host` 里。
    #[cfg(windows)]
    #[test]
    fn native_context_menu_items_are_present() {
        let src = include_str!("pet.rs");
        // 只看菜单构造那一段：别处的同名字符串（提示词之类）不该误判成菜单项。
        let start = src.find("fn show_context_menu").expect("找不到 show_context_menu");
        let body = &src[start..start + src[start..].find("fn rebuild_webview").unwrap_or(0)];
        for label in [
            "打开控制台",
            "调整模型",
            "置顶",
            "穿透",
            "重置模型大小",
            "重置视窗位置",
            "主动反应",
            "刷新模型",
            "更换形象",
            "关闭桌宠",
        ] {
            assert!(body.contains(label), "原生菜单缺了「{label}」");
        }
        // 收尾两步：菜单句柄要删，且要排掉 `TrackPopupMenuEx` 留下的空消息。
        assert!(body.contains("DestroyMenu"));
        assert!(body.contains("WM_NULL"));
        // 菜单必须在窗口线程里从消息分支调起，不能在 COM 回调里直接弹。
        assert!(src.contains("WM_PET_CONTEXT_MENU"));
        // CMD-076 Item 4：菜单是 Lunac 深色的 owner-draw（不再用系统浅色默认样式）。
        assert!(src.contains("MFT_OWNERDRAW"));
        assert!(src.contains("insert_owner_item"));
        assert!(src.contains("fn draw_owner_menu"));
        assert!(src.contains("WM_MEASUREITEM"));
        assert!(src.contains("WM_DRAWITEM"));
    }

    /// CMD-076 Item 1：快速退出必须存在且真的接在 `lunac_log_shutdown` 上。
    #[test]
    fn shutdown_fast_teardown_is_wired() {
        let pet_src = include_str!("pet.rs");
        assert!(pet_src.contains("pub fn shutdown()"));
        // 隐藏两个窗口 + 400ms 上限 + 20ms 轮询。
        assert!(pet_src.contains("SW_HIDE"));
        assert!(pet_src.contains("from_millis(400)"));
        assert!(pet_src.contains("from_millis(20)"));
        assert!(pet_src.contains("crate::mouse_hook::stop()"));
        assert!(pet_src.contains("stop_proactive_worker()"));
        let lib_src = include_str!("lib.rs");
        assert!(
            lib_src.contains("pet::shutdown();"),
            "lunac_log_shutdown 必须调 pet::shutdown()"
        );
    }

    /// CMD-076 Item 2 / 3 / 4：页面契约（Esc 清空、未选用、穿透确认、热键落盘翻转）。
    #[test]
    fn cmd_076_page_and_hotkey_contracts() {
        assert!(HOST_HTML.contains("function clearHotkeyKeys"));
        assert!(HOST_HTML.contains("data-hk-index"));
        assert!(HOST_HTML.contains("未选用"));
        assert!(HOST_HTML.contains("开启鼠标穿透后，按住 Alt + 鼠标右键可呼出桌宠菜单，确定开启吗？"));
        let pet_src = include_str!("pet.rs");
        assert!(pet_src.contains("persist_hotkey_enabled"));
        assert!(pet_src.contains("fn confirm_click_through"));
        assert!(pet_src.contains("deliver_alt_rclick"));
    }

    #[test]
    fn host_html_has_eight_edge_resize_strips() {
        // 8 条边 / 角各要有自己的抓取区，且方向名与 `edge_hit_test` 认的名字一致。
        for edge in ["n", "s", "e", "w", "ne", "nw", "se", "sw"] {
            let needle = format!("data-edge=\"{edge}\"");
            assert!(HOST_HTML.contains(&needle), "缺了方向 {edge} 的抓取区");
            assert!(edge_hit_test(edge).is_some(), "方向 {edge} 没有命中码");
        }
        // 页面只报方向、由宿主接管拖拽循环：这两条消息名必须对得上。
        assert!(HOST_HTML.contains("'resize-edge'"));
        assert!(HOST_HTML.contains("syncResizeEdges"));
        // 引擎缺失提示必须指到新路径（旧的 `<exe>\\Modules\\pet\\engine\\` 会把人指到空目录）。
        assert!(HOST_HTML.contains("plugins\\\\pet\\\\engine\\\\"));
        assert!(!HOST_HTML.contains("Modules\\\\pet\\\\engine"));
    }

    #[test]
    fn engine_assets_reject_traversal_and_absolute_paths() {
        let root = temp_dir("engine-traversal");
        let engine = root.join("plugins").join("pet").join("engine");
        std::fs::create_dir_all(engine.join("sub")).unwrap();
        std::fs::write(engine.join("ok.js"), "console.log(1)").unwrap();
        std::fs::write(engine.join("sub").join("deep.js"), "x").unwrap();
        std::fs::create_dir_all(root.join("config")).unwrap();
        std::fs::write(root.join("config").join("ai.json"), "{}").unwrap();

        // 正常相对路径（含子目录）照旧可读。
        let ok = safe_engine_asset(&engine, "ok.js").expect("引擎目录内的普通文件");
        assert_eq!(ok, engine.join("ok.js").canonicalize().unwrap());
        assert!(safe_engine_asset(&engine, "sub/deep.js").is_ok());

        // 越界：三条都必须 Traversal。
        for rest in [
            "../../../config/ai.json",
            "sub/../../config/ai.json",
            "..\\..\\..\\config\\ai.json",
        ] {
            assert_eq!(
                safe_engine_asset(&engine, rest),
                Err(EngineAssetError::Traversal),
                "越界路径必须被拒：{rest}"
            );
        }
        // 绝对 / 盘符 / UNC / 编码残留 / 空 一律拒。
        for rest in [
            "/etc/passwd",
            "C:/Windows/win.ini",
            "\\\\server\\share\\a.js",
            "%2e%2e/config/ai.json",
            "",
        ] {
            assert_eq!(
                safe_engine_asset(&engine, rest),
                Err(EngineAssetError::Traversal),
                "非普通相对路径必须被拒：{rest}"
            );
        }
        // CMD-054：**词法合法但盘上没有** 必须是 Missing（→ 404），不是 Traversal（→ 403）。
        // 引擎没装时用户看到「缺 live2d-engine.js」，而不是一句会被误读成「被拦截」的 403。
        assert_eq!(
            safe_engine_asset(&engine, "live2d-engine.js"),
            Err(EngineAssetError::Missing)
        );
        assert_eq!(
            safe_engine_asset(&engine, "sub/nope.js"),
            Err(EngineAssetError::Missing)
        );
        // 引擎目录整个不存在：也是 Missing（另一台只拷了 exe 的机器就是这个形状）。
        let absent = root.join("plugins").join("pet").join("engine-missing");
        assert_eq!(
            safe_engine_asset(&absent, "live2d-engine.js"),
            Err(EngineAssetError::Missing)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// CMD-054：8 个方向名 → Win32 命中测试码，一个都不能错位。
    ///
    /// 错位的后果是「抓右下角窗口朝左上跳」，而且只靠肉眼看不出是哪条映射反了。
    #[test]
    fn edge_hit_test_maps_all_eight_directions() {
        let expected = [
            ("n", 12u32),
            ("s", 15),
            ("e", 11),
            ("w", 10),
            ("ne", 14),
            ("nw", 13),
            ("se", 17),
            ("sw", 16),
        ];
        for (edge, ht) in expected {
            assert_eq!(edge_hit_test(edge), Some(ht), "方向 {edge} 的命中码不对");
        }
        // 未知 / 空 / 大小写不同 一律 None（调用方据此静默丢弃，不去动窗口）。
        for edge in ["", "x", "SE", "center", "north"] {
            assert_eq!(edge_hit_test(edge), None, "未知方向必须拒掉：{edge}");
        }
        // 8 个码互不相同：有两个方向撞码就说明表写重了。
        let mut codes: Vec<u32> = expected.iter().map(|(_, ht)| *ht).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), 8);
    }

    #[test]
    fn config_path_uses_the_state_apps_bucket() {
        let p = config_path(std::path::Path::new("C:/lunac"));
        assert_eq!(
            p,
            std::path::Path::new("C:/lunac")
                .join("state")
                .join("apps")
                .join("pet")
                .join("lunac.pet.v1.json")
        );
    }

    #[test]
    fn mime_matches_extensions() {
        assert_eq!(mime_of(std::path::Path::new("a.png")), "image/png");
        assert_eq!(mime_of(std::path::Path::new("a.MODEL3.JSON")), "application/json; charset=utf-8");
        assert_eq!(mime_of(std::path::Path::new("a.moc3")), "application/octet-stream");
    }

    // ── CMD-034 ──────────────────────────────────────────────────

    /// Item 4：人格只有一份，落在 `<exe>/config/pet-persona.md`。
    #[test]
    fn persona_path_is_config_not_moduledata() {
        let path = persona_path();
        assert!(
            path.ends_with(
                std::path::Path::new("config")
                    .join("pet")
                    .join("pet-persona.md")
            ),
            "人格必须在 config/pet/ 下：{}",
            path.display()
        );
        // 旧位置仍在（回落读用），且与新位置不同。
        let legacy = persona_legacy_path();
        assert!(legacy.ends_with(
            std::path::Path::new("state")
                .join("apps")
                .join("pet")
                .join("pet-persona.md")
        ));
        assert_ne!(path, legacy);
        // 与 `memory.rs` 同一口径：那边也是 `<root>/config/pet/pet-persona.md`。
        let root = path
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .unwrap_or(&path);
        assert_eq!(crate::memory::pet_persona_path(root), path);
    }

    /// Item 4：旧位置 `ModuleData/pet/pet-persona.md` 只在读不到新文件时回落，并顺手迁移。
    #[test]
    fn persona_migrates_from_plugin_data_once() {
        let root = temp_dir("persona-migrate");
        let new_path = root.join("config").join("pet").join("pet-persona.md");
        let legacy = root
            .join("state")
            .join("apps")
            .join("pet")
            .join("pet-persona.md");
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, "旧人格").unwrap();

        // 新文件不存在 ⇒ 读到旧内容，并把它搬到 config/。
        assert_eq!(read_persona_at(&new_path, &legacy), "旧人格");
        assert!(new_path.is_file(), "回落读之后必须已迁移到 config/");
        assert_eq!(std::fs::read_to_string(&new_path).unwrap(), "旧人格");

        // 两边都有 ⇒ 新文件优先（迁移只做一次，不会覆盖用户后来改的内容）。
        std::fs::write(&new_path, "新人格").unwrap();
        assert_eq!(read_persona_at(&new_path, &legacy), "新人格");

        // 都没有 ⇒ 空串（不是 panic）。
        let empty = temp_dir("persona-empty");
        assert_eq!(
            read_persona_at(
                &empty.join("config").join("pet").join("pet-persona.md"),
                &empty.join("state").join("apps").join("pet").join("pet-persona.md")
            ),
            ""
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&empty);
    }

    /// CMD-081：`persona-activate` 切到另一条桌宠预设，并把正文同步进 `pet-persona.md`。
    #[test]
    fn persona_activate_switches_pet_preset_and_syncs_md() {
        let root = temp_dir("persona-activate");
        let seed = json!({
            "activeAiId": "ai-a",
            "activePetId": "pet-a",
            "personas": [
                { "id": "ai-a", "name": "AI", "scope": "ai", "role": "", "prompt": "AI ONLY" },
                { "id": "pet-a", "name": "Pet A", "scope": "pet", "role": "", "prompt": "PET A" },
                { "id": "pet-b", "name": "Pet B", "scope": "both", "role": "", "prompt": "PET B" }
            ]
        });
        crate::chat_settings::save_personas(&root, &seed).expect("seed personas");

        activate_pet_persona_at(&root, "pet-b").expect("activate pet-b");

        let value: Value =
            serde_json::from_str(&crate::chat_settings::personas_json(&root)).expect("json");
        assert_eq!(value["activePetId"], "pet-b");
        assert_eq!(
            std::fs::read_to_string(root.join("config").join("pet").join("pet-persona.md"))
                .unwrap(),
            "PET B"
        );
        // 只动桌宠侧：AI 的激活项与人格文件不受影响。
        assert_eq!(value["activeAiId"], "ai-a");
        assert_eq!(
            std::fs::read_to_string(root.join("config").join("ai").join("persona.md")).unwrap(),
            "AI ONLY"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// CMD-081：保存 / 合并桌宠人格只更新当前激活桌宠预设，AI 专属预设原样保留。
    #[test]
    fn persona_save_updates_only_active_pet_preset() {
        let root = temp_dir("persona-save");
        let seed = json!({
            "activeAiId": "ai-a",
            "activePetId": "pet-a",
            "personas": [
                { "id": "ai-a", "name": "AI", "scope": "ai", "role": "", "prompt": "AI ONLY" },
                { "id": "pet-a", "name": "Pet A", "scope": "pet", "role": "", "prompt": "OLD PET" },
                { "id": "pet-b", "name": "Pet B", "scope": "pet", "role": "", "prompt": "OTHER PET" }
            ]
        });
        crate::chat_settings::save_personas(&root, &seed).expect("seed personas");

        save_persona_text_at(&root, "NEW PET PERSONA").expect("save persona");

        let value: Value =
            serde_json::from_str(&crate::chat_settings::personas_json(&root)).expect("json");
        let personas = value["personas"].as_array().expect("personas");
        let prompt_of = |id: &str| {
            personas
                .iter()
                .find(|persona| persona["id"] == id)
                .and_then(|persona| persona["prompt"].as_str())
                .unwrap_or("")
                .to_string()
        };
        assert_eq!(prompt_of("pet-a"), "NEW PET PERSONA");
        // AI 专属 / 非激活桌宠预设都不能被桌宠人格编辑波及。
        assert_eq!(prompt_of("ai-a"), "AI ONLY");
        assert_eq!(prompt_of("pet-b"), "OTHER PET");
        assert_eq!(
            std::fs::read_to_string(root.join("config").join("pet").join("pet-persona.md"))
                .unwrap(),
            "NEW PET PERSONA"
        );

        // 合并建议走同一条同步路径：`.md` 变长后，激活预设的 prompt 也必须跟上。
        let suggestions = crate::memory::pet_dir(&root).join("PERSONA_SUGGESTIONS.md");
        std::fs::create_dir_all(suggestions.parent().unwrap()).unwrap();
        std::fs::write(&suggestions, "- 说话再温柔一点\n").unwrap();
        let merged: Value = serde_json::from_str(
            &crate::memory::merge_persona_suggestion_json(&root, "说话再温柔一点"),
        )
        .expect("merge json");
        assert_eq!(merged["ok"], true);
        let merged_text = read_persona_for(&root);
        save_persona_text_at(&root, &merged_text).expect("sync merged persona");
        let value: Value =
            serde_json::from_str(&crate::chat_settings::personas_json(&root)).expect("json");
        let personas = value["personas"].as_array().expect("personas");
        let prompt_of = |id: &str| {
            personas
                .iter()
                .find(|persona| persona["id"] == id)
                .and_then(|persona| persona["prompt"].as_str())
                .unwrap_or("")
                .to_string()
        };
        assert_eq!(prompt_of("pet-a"), "NEW PET PERSONA\n\n说话再温柔一点");
        assert_eq!(prompt_of("ai-a"), "AI ONLY");
        assert_eq!(prompt_of("pet-b"), "OTHER PET");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Item 1：`extraMotions` 的字段名必须是引擎读的 `file`（见 live2d-engine.js 的 `m.file`）。
    #[test]
    fn extra_motions_use_engine_file_field() {
        let dir = temp_dir("extra-motions");
        let model = dir.join("m.model3.json");
        std::fs::write(&model, "{}").unwrap();
        std::fs::write(dir.join("b.motion3.json"), "{}").unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("a.motion3.json"), "{}").unwrap();

        let mut cfg = parse_config("{}");
        cfg.model = model.to_string_lossy().to_string();
        let value = config_with_extra_motions(&cfg);
        let extras = value["extraMotions"].as_array().expect("必须是数组");
        assert_eq!(extras.len(), 2);
        for entry in extras {
            // 引擎的 `filter(m => m && m.file)`：没有 `file` 的条目会被整条丢掉。
            let file = entry["file"].as_str().expect("每条都必须有 file 字段");
            assert!(file.ends_with(".motion3.json"), "file 必须是绝对路径：{file}");
            assert_eq!(entry["path"].as_str(), Some(file));
            assert!(entry["name"].is_string());
        }

        // 没模型 ⇒ 空数组（不是 null；页面 `c.extraMotions || []` 走同一路）。
        let empty = config_with_extra_motions(&parse_config("{}"));
        assert_eq!(empty["extraMotions"], json!([]));
        assert_eq!(empty["physicsOutputs"], json!([]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Item 1：物理输出清单跟着配置一起下发（调试页滑条据此过滤）。
    #[test]
    fn config_payload_carries_physics_outputs() {
        let dir = temp_dir("physics-out");
        let model = dir.join("m.model3.json");
        let physics = dir.join("m.physics3.json");
        std::fs::write(
            &model,
            r#"{"FileReferences":{"Physics":"m.physics3.json"}}"#,
        )
        .unwrap();
        std::fs::write(
            &physics,
            r#"{"PhysicsSettings":[{"Output":[{"Destination":{"Id":"ParamHairFront"}},
                {"Destination":{"Id":"ParamHairBack"}}]}]}"#,
        )
        .unwrap();
        let mut cfg = parse_config("{}");
        cfg.model = model.to_string_lossy().to_string();
        let value = config_with_extra_motions(&cfg);
        let outs: Vec<String> = value["physicsOutputs"]
            .as_array()
            .expect("必须是数组")
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect();
        assert_eq!(outs, vec!["ParamHairFront", "ParamHairBack"]);
        // `config_payload` 是发往页面的那条消息（`apply`），必须带同样的字段。
        let payload: Value = serde_json::from_str(&config_payload(&cfg)).unwrap();
        assert_eq!(payload["type"], "apply");
        assert_eq!(payload["config"]["physicsOutputs"], value["physicsOutputs"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Item 1：控制台的缩放滑条（百分比）与偏移一起落盘 —— 只记 scale 会让形象跳回中心。
    #[test]
    fn scale_message_persists_offsets_as_integers() {
        // 纯函数口径：与 `handle_display_message("scale")` 里的一致（有限值取整，否则归零）。
        assert_eq!(round_offset(12.7), 13.0);
        assert_eq!(round_offset(12.4), 12.0);
        assert_eq!(round_offset(-3.2), -3.0);
        assert_eq!(round_offset(f64::NAN), 0.0);
        assert_eq!(round_offset(f64::INFINITY), 0.0);
    }

    // ── CMD-060 ──────────────────────────────────────────────────

    /// Item 1：模型文件夹扫描必须**递归**进子目录，五类文件都要认。
    ///
    /// 只扫一层时，`模型名/motions/`、`模型名/Export/` 里的动作 / 热键全部看不见，
    /// 导入完就是「动作 0 个、热键 0 条」。
    #[test]
    fn scan_model_folder_recurses_into_subdirectories() {
        let dir = temp_dir("scan-recursive");
        std::fs::create_dir_all(dir.join("motions")).unwrap();
        std::fs::create_dir_all(dir.join("Export")).unwrap();
        std::fs::write(dir.join("cat.model3.json"), "{}").unwrap();
        std::fs::write(dir.join("motions").join("wave.motion3.json"), "{}").unwrap();
        std::fs::write(dir.join("motions").join("smile.exp3.json"), "{}").unwrap();
        std::fs::write(dir.join("Export").join("keys.vtube.json"), "{}").unwrap();
        std::fs::write(dir.join("cat.cdi3.json"), "{}").unwrap();
        // 不相干的文件不许进结果。
        std::fs::write(dir.join("motions").join("readme.txt"), "x").unwrap();

        let scan = scan_model_folder(&dir.to_string_lossy()).expect("扫描应成功");
        let names = |key: &str| -> Vec<String> {
            scan[key]
                .as_array()
                .unwrap_or_else(|| panic!("{key} 必须是数组"))
                .iter()
                .map(|v| {
                    v.as_str()
                        .unwrap()
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap()
                        .to_string()
                })
                .collect()
        };
        assert_eq!(names("model3"), vec!["cat.model3.json"]);
        assert_eq!(names("cdi3"), vec!["cat.cdi3.json"]);
        assert_eq!(names("motion3"), vec!["wave.motion3.json"], "子目录里的动作要算进来");
        assert_eq!(names("exp3"), vec!["smile.exp3.json"], "子目录里的表情要算进来");
        assert_eq!(names("vtube"), vec!["keys.vtube.json"], "Export/ 里的热键表要算进来");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Item 1：VTS 的两种导出写法都要能解析出键位。
    ///
    /// VTS 自己导的是 PascalCase（`Name` / `Action` / `File` / `Triggers`），
    /// 旧导出是 camelCase（`name` / `action` / `file` / `hotkey`）。只认一种就漏条目。
    #[test]
    fn vtube_import_accepts_pascal_case_and_triggers() {
        let dir = temp_dir("vtube-pascal");
        let file = dir.join("hotkeys.vtube.json");
        std::fs::write(
            &file,
            serde_json::json!({
                "Hotkeys": [
                    {
                        "Name": "挥手",
                        "Action": "TriggerAnimation",
                        "File": "motions/挥手.motion3.json",
                        "Triggers": { "Trigger1": "LeftControl", "Trigger2": "Key1" }
                    },
                    {
                        "Name": "微笑",
                        "Action": "TriggerExpression",
                        "File": "expressions/微笑.exp3.json",
                        "Hotkey": "LeftShift+Key2"
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let (items, error) = read_vtube_hotkeys(&file.to_string_lossy());
        assert!(error.is_empty(), "不该报错：{error}");
        assert_eq!(items.len(), 2, "两条都要导入：{items:?}");
        // PascalCase + Triggers → 规范键位串。
        assert_eq!(items[0]["keys"], json!("Ctrl+1"), "Triggers 要翻成 Ctrl+1：{items:?}");
        assert_eq!(items[0]["actionType"], json!("motion"));
        assert_eq!(items[0]["action"]["name"], json!("挥手"));
        // camelCase 的 `Hotkey` 继续可用。
        assert_eq!(items[1]["keys"], json!("Shift+2"));
        assert_eq!(items[1]["actionType"], json!("expression"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Item 1：导入模型文件夹时，文件夹里自带的 `*.vtube.json` 自动落成热键表。
    #[test]
    fn import_hotkeys_from_folder_writes_the_sidecar() {
        let dir = temp_dir("hotkeys-autoload");
        std::fs::create_dir_all(dir.join("Export")).unwrap();
        std::fs::write(
            dir.join("Export").join("a.vtube.json"),
            serde_json::json!({
                "hotkeys": [{ "name": "A", "action": "TriggerAnimation", "file": "a.motion3.json",
                    "hotkey": "LeftAlt+Key9" }]
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join("b.vtube.json"),
            serde_json::json!({
                "hotkeys": [{ "name": "B", "action": "TriggerAnimation", "file": "b.motion3.json",
                    "hotkey": "LeftAlt+Key8" }]
            })
            .to_string(),
        )
        .unwrap();

        let count = import_hotkeys_from_folder(&dir);
        assert_eq!(count, 2, "两个文件的条目都要进表");
        let hotkeys = read_hotkeys(&dir);
        assert_eq!(hotkeys.len(), 2, "侧车文件里应当是两条：{hotkeys:?}");
        // 跨文件不能撞 id（同一个 `vtube-1` 会让页面 toggle 到错行）。
        let ids: Vec<String> = hotkeys
            .iter()
            .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1], "两条 id 必须不同：{ids:?}");
        // 用户 2026-12-01：导入进来的热键默认**全关**，等用户自己打开。
        assert!(
            hotkeys
                .iter()
                .all(|item| item["enabled"] == Value::Bool(false)),
            "导入不该点亮任何一条：{hotkeys:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 用户 2026-12-01：开关只改自己那一条，别的条目的状态不受影响。
    #[test]
    fn set_hotkey_enabled_patches_only_that_entry() {
        let dir = temp_dir("hotkeys-patch-one");
        write_sidecar(
            &dir,
            SIDECAR_HOTKEYS,
            &json!({ "hotkeys": [
                { "id": "a", "name": "甲", "keys": "Ctrl+F1", "enabled": false,
                  "action": { "type": "expression", "name": "x" } },
                { "id": "b", "name": "乙", "keys": "Ctrl+F2", "enabled": false,
                  "action": { "type": "expression", "name": "y" } },
                { "id": "c", "name": "丙", "keys": "Ctrl+F3", "enabled": false,
                  "action": { "type": "expression", "name": "z" } }
            ] })
            .to_string(),
        )
        .unwrap();

        // 打开乙：甲 / 丙 必须还是关的。
        let list = set_hotkey_enabled(&dir, "b", "Ctrl+F2", "乙", true).unwrap();
        assert_eq!(list[1]["enabled"], Value::Bool(true));
        assert_eq!(list[0]["enabled"], Value::Bool(false), "甲 不能被顺带打开");
        assert_eq!(list[2]["enabled"], Value::Bool(false), "丙 不能被顺带打开");

        // 再打开丙：乙 的开启状态必须还在（这就是原来「打开一个、另一个掉回去」）。
        let list = set_hotkey_enabled(&dir, "c", "Ctrl+F3", "丙", true).unwrap();
        assert_eq!(list[1]["enabled"], Value::Bool(true), "乙 要保持开着");
        assert_eq!(list[2]["enabled"], Value::Bool(true));
        let disk = read_hotkeys(&dir);
        assert_eq!(disk[1]["enabled"], Value::Bool(true), "落盘的乙也是开的");
        assert_eq!(disk[2]["enabled"], Value::Bool(true), "落盘的丙也是开的");

        // 找得到不到那条：不该报错也不该写坏表。
        assert!(set_hotkey_enabled(&dir, "nope", "", "", true).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 整表保存（录键位 / 改动作类型 / 删条目）不许顺带改开关：`enabled` 以盘上为准。
    #[test]
    fn whole_table_save_keeps_disk_enabled_flags() {
        let dir = temp_dir("hotkeys-merge-enabled");
        write_sidecar(
            &dir,
            SIDECAR_HOTKEYS,
            &json!({ "hotkeys": [
                { "id": "a", "name": "甲", "keys": "Ctrl+F1", "enabled": true,
                  "action": { "type": "expression", "name": "x" } }
            ] })
            .to_string(),
        )
        .unwrap();

        // 页面拿到的是一份「甲 是关的」的旧快照，改完键位整表回写。
        let stale = normalize_hotkeys(Some(&json!([
            { "id": "a", "name": "甲", "keys": "Ctrl+F4", "enabled": false,
              "action": { "type": "expression", "name": "x" } }
        ])));
        let merged = merge_enabled_from_disk(&dir, stale);
        assert_eq!(merged[0]["keys"], json!("Ctrl+F4"), "键位按新值走");
        assert_eq!(
            merged[0]["enabled"],
            Value::Bool(true),
            "开关必须跟着盘上那条，不能被旧快照抹掉"
        );
        // 盘上没有的新条目：保留传进来的值（新录的热键默认关）。
        let fresh = merge_enabled_from_disk(&dir, vec![json!({ "id": "z", "keys": "Ctrl+F9" })]);
        assert_eq!(
            fresh[0].get("enabled"),
            Some(&Value::Bool(false)),
            "新条目默认写入 enabled:false（开关只能由 set_hotkey_enabled 打开）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Item 1：模型目录里的独立 `*.exp3.json` 会进配置（控制台才看得见）。
    #[test]
    fn config_payload_carries_standalone_expressions() {
        let dir = temp_dir("extra-expressions");
        let model = dir.join("m.model3.json");
        std::fs::create_dir_all(dir.join("expressions")).unwrap();
        std::fs::write(&model, r#"{"FileReferences":{}}"#).unwrap();
        std::fs::write(dir.join("expressions").join("blink.exp3.json"), "{}").unwrap();

        let cfg = parse_config(&json!({ "model": model.to_string_lossy() }).to_string());
        let value = config_with_extra_motions(&cfg);
        let names: Vec<String> = value["extraExpressions"]
            .as_array()
            .expect("必须是数组")
            .iter()
            .map(|item| item["name"].as_str().unwrap_or("").to_string())
            .collect();
        assert_eq!(names, vec!["blink"], "独立的 exp3 要在清单里：{names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 用户 2026-12-03：重开桌宠时「上次开着的热键」要能自己生效。
    ///
    /// 开关的真相在 `lunac.hotkeys.json` 的 `enabled`，但把效果套到模型上的只有
    /// 显示窗（引擎在它那儿）。这份 `apply.config` 不带 `hotkeys` 时显示窗手里是
    /// 空表 —— 开关显示「开」，模型上什么都没有。
    #[test]
    fn config_payload_carries_hotkeys_for_display_window() {
        let dir = temp_dir("config-hotkeys");
        let model = dir.join("m.model3.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&model, r#"{"FileReferences":{}}"#).unwrap();
        write_sidecar(
            &dir,
            SIDECAR_HOTKEYS,
            &json!({ "hotkeys": [
                { "id": "a", "name": "去水印", "keys": "0", "enabled": true,
                  "action": { "type": "expression", "name": "去水印" } },
                { "id": "b", "name": "拿扇", "keys": "1", "enabled": false,
                  "action": { "type": "expression", "name": "拿扇" } }
            ] })
            .to_string(),
        )
        .unwrap();

        let cfg = parse_config(&json!({ "model": model.to_string_lossy() }).to_string());
        let value = config_with_extra_motions(&cfg);
        let list = value["hotkeys"].as_array().expect("config 必须带 hotkeys");
        assert_eq!(list.len(), 2, "两条都要带上：{list:?}");
        assert_eq!(list[0]["enabled"], Value::Bool(true), "开着的那条要如实带着");
        assert_eq!(list[1]["enabled"], Value::Bool(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Item 6：抓屏落点固定在 `<缓存>/media/pet-screen/`，且写出的是真 PNG。
    ///
    /// 这里只测「编码 + 落盘」那一段：`BitBlt` 需要**可抓的桌面会话**，
    /// 在无交互会话（CI）里系统自己就返回失败，跟本模块的实现无关 ——
    /// 把那种环境因素写进断言只会得到一个永远红的测试。
    #[test]
    fn silent_capture_writes_png_into_the_media_cache() {
        let root = temp_dir("capture-root");
        // 2×2 的纯红 BGRA（alpha 由抓屏那段补，这里刻意给 0 验证不透明补位不在这里做）。
        let pixels = [0u8, 0, 255, 255].repeat(4);
        let path = save_screen_bgra(&root, 2, 2, pixels).expect("编码应成功");
        assert!(path.is_file(), "抓屏文件必须存在：{}", path.display());
        let text = path.to_string_lossy().to_string();
        assert!(
            text.contains("pet-screen"),
            "落点要在 pet-screen 目录里：{text}"
        );
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "必须是 PNG");
        // 尺寸不对 / 像素长度不对：报错而不是写出半张图。
        assert!(save_screen_bgra(&root, 0, 2, vec![0; 16]).is_err());
        assert!(save_screen_bgra(&root, 2, 2, vec![0; 8]).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}