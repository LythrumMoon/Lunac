use super::*;

/// 与 v1 `live2d.ts` 的 `PET_SCALE_MIN/MAX` 同值（越界静默回落 1）。
pub const PET_SCALE_MIN: f64 = 0.4;
pub const PET_SCALE_MAX: f64 = 8.0;

/// v1 清单 `window` 段的宽 / 高（逻辑像素）。
pub const PET_WIN_W_DEFAULT: f64 = 320.0;
pub const PET_WIN_H_DEFAULT: f64 = 510.0;
pub(crate) const PET_WIN_W_MIN: f64 = 160.0;
pub(crate) const PET_WIN_W_MAX: f64 = 1000.0;
pub(crate) const PET_WIN_H_MIN: f64 = 250.0;
pub(crate) const PET_WIN_H_MAX: f64 = 1200.0;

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
    /// 对外字段名 `winX` / `winY`（旧 `posX` / `posY` 仍可读入）。
    #[serde(default, rename = "winX", alias = "posX")]
    pub pos_x: Option<i32>,
    #[serde(default, rename = "winY", alias = "posY")]
    pub pos_y: Option<i32>,
    /// 窗口宽 / 高（逻辑像素）。
    #[serde(default = "default_win_w")]
    pub win_w: f64,
    #[serde(default = "default_win_h")]
    pub win_h: f64,
    /// 桌宠对话的思考力度上限（Batch 21）：`off` | `low` | `medium`。
    ///
    /// 只作用于桌宠槽（`SLOT_PET`）—— 主聊天的模型配置一个字节都不动。
    #[serde(default = "default_pet_thinking_effort")]
    pub pet_thinking_effort: String,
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
pub(crate) const HOTKEY_MODS: [&str; 3] = ["Ctrl", "Shift", "Alt"];

/// 主键的规范写法（`numpad1` → `Numpad1`、`keya` → `A`、`space` → `Space`）。
///
/// 页面侧 `mainKeyOf` 直接用 `ev.code` 拼出这种形状；宿主侧收到手写 / AI 生成的
/// 热键时也得折成同一形状，否则「Ctrl+numpad1」和「Ctrl+Numpad1」会被当成两条。
pub(crate) fn canonical_main_key(main: &str) -> Option<String> {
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
pub(crate) fn virtual_key_code(main: &str) -> Option<u32> {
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

pub(crate) fn one() -> f64 {
    1.0
}
pub(crate) fn yes() -> bool {
    true
}
pub(crate) fn default_win_w() -> f64 {
    PET_WIN_W_DEFAULT
}
pub(crate) fn default_win_h() -> f64 {
    PET_WIN_H_DEFAULT
}
/// 桌宠思考力度默认值（Batch 21）：`low`。
pub const PET_THINKING_EFFORT_DEFAULT: &str = "low";
/// 桌宠思考力度的全部合法档位。
pub const PET_THINKING_EFFORTS: [&str; 3] = ["off", "low", "medium"];

pub(crate) fn default_pet_thinking_effort() -> String {
    PET_THINKING_EFFORT_DEFAULT.to_string()
}

/// 收敛桌宠思考力度：只认 `off` / `low` / `medium`，其余（含空）一律回落 `low`。
///
/// **纯函数**：配置读侧、控制台 POST、以及 `/api/agent/pet/resume` 的实际透传
/// 都走同一个口径，不会出现「控制台显示 low、实际按 medium 跑」的分叉。
pub fn normalize_pet_thinking_effort(value: &str) -> String {
    let lower = value.trim().to_ascii_lowercase();
    if PET_THINKING_EFFORTS.contains(&lower.as_str()) {
        lower
    } else {
        PET_THINKING_EFFORT_DEFAULT.to_string()
    }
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
            pet_thinking_effort: default_pet_thinking_effort(),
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
        self.pet_thinking_effort = normalize_pet_thinking_effort(&self.pet_thinking_effort);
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
    let mut cfg = match crate::hot_config_cache::read_cached_string(&path) {
        Some(text) => parse_config(&text),
        None => PetConfig::default(),
    };
    overlay_model_pet(&mut cfg);
    cfg
}

/// 把 `<模型目录>/lunac.pet.json` 的 `transform` / `params` / `hotkeys` 叠回配置。
pub(crate) fn overlay_model_pet(cfg: &mut PetConfig) {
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
    crate::hot_config_cache::write_cached_string(&path, &text)
        .map_err(|e| format!("写配置失败：{e}"))?;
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
pub(crate) const PROACTIVE_INTERVAL: (u32, u32, u32) = (1, 1440, 30);
pub(crate) const PROACTIVE_CAP: (u32, u32, u32) = (0, 200, 20);
pub(crate) const PROACTIVE_POLL: (u32, u32, u32) = (5, 600, 20);
pub(crate) const PROACTIVE_GAP: (u32, u32, u32) = (30, 3600, 600);
pub(crate) const PROACTIVE_DIFF: (u32, u32, u32) = (1, 64, 12);

pub(crate) fn clamp_int(value: Option<&Value>, (min, max, fallback): (u32, u32, u32)) -> u32 {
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

