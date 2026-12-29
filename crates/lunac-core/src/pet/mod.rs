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


mod bridge;
mod config;
mod console;
mod hotkeys;
mod import;
mod models;
mod persona;
mod proactive;
mod screen;
mod sidecar;

#[cfg(windows)]
mod windows_host;

pub use bridge::*;
pub use config::*;
pub use console::*;
pub use hotkeys::*;
pub use import::*;
pub use models::*;
pub use persona::*;
pub use proactive::*;
pub use screen::*;
pub use sidecar::*;

/// host 页面：透明背景 + 图片 / Live2D 两条渲染路径 + 右键菜单 + 拖动 / 滚轮缩放。
///
/// 与 v1 `pet.ts` 的对齐点：
///   · 形象二选一（`model` 优先）、空状态提示、图片「呼吸感」、滚轮以指针为锚缩放；
///   · 左键按住拖动窗口（v1 `getCurrentWindow().startDragging()`）；未拖动的一次点击
///     播放模型自带的第一个动作组（v1 用热键播动作，这里给一个无需控制台的入口）；
///   · 右键菜单：打开控制台 / 隐藏桌宠 / 退出桌宠（v1 菜单的「设置 / 关闭」两项的 v2 版）。
pub const HOST_HTML: &str = include_str!(concat!(env!("OUT_DIR"), "/host.html"));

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

#[cfg(test)]
#[path = "pet/tests.rs"]
mod tests;

#[cfg(test)]
mod model_params_tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-model-params-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// cd13.json 全量参数 + 置顶值覆写；没有 `pinnedParams` 时也要返回全量。
    #[test]
    fn read_model_params_loads_cdi3_and_merges_pinned_values() {
        let dir = temp_dir("cdi3");
        std::fs::write(dir.join("m.model3.json"), "{}").unwrap();
        std::fs::write(
            dir.join("m.cdi3.json"),
            r#"{"Version":3,"Parameters":[
                {"Id":"ParamAngleX","Name":"角度 X"},
                {"Id":"ParamEyeLOpen","Name":""}
            ]}"#,
        )
        .unwrap();

        // 一个置顶值都没存：仍然是 cdi3 全量参数，value 全是 0.0。
        let all = read_model_params(&dir);
        assert_eq!(all.len(), 2, "缺 pinnedParams 也要回全量参数：{all:?}");
        assert_eq!(all[0]["id"], json!("ParamAngleX"));
        assert_eq!(all[0]["name"], json!("角度 X"));
        assert_eq!(all[0]["value"], json!(0.0));
        assert_eq!(all[1]["id"], json!("ParamEyeLOpen"));
        assert_eq!(all[1]["name"], json!("ParamEyeLOpen"));

        // 置顶值覆写对应 id；cdi3 里没列出的条目也要跟上来。
        write_params(
            &dir,
            &[
                json!({ "id": "ParamAngleX", "value": 12.5 }),
                json!({ "id": "ParamBodyAngleZ", "value": -4.0 }),
            ],
        )
        .unwrap();
        let merged = read_model_params(&dir);
        assert_eq!(merged.len(), 3, "cdi3 全量 + 剩余置顶项：{merged:?}");
        assert_eq!(merged[0]["id"], json!("ParamAngleX"));
        assert_eq!(merged[0]["value"], json!(12.5));
        assert_eq!(merged[1]["id"], json!("ParamEyeLOpen"));
        assert_eq!(merged[1]["value"], json!(0.0));
        assert_eq!(merged[2]["id"], json!("ParamBodyAngleZ"));
        assert_eq!(merged[2]["value"], json!(-4.0));

        // 没有 cdi3.json 的目录：直接回落 read_params。
        let plain = temp_dir("cdi3-plain");
        std::fs::write(plain.join("m.model3.json"), "{}").unwrap();
        assert!(read_model_params(&plain).is_empty());
        write_params(&plain, &[json!({ "id": "ParamAngleY", "value": 3.0 })]).unwrap();
        let fallback = read_model_params(&plain);
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0]["id"], json!("ParamAngleY"));
        assert_eq!(fallback[0]["value"], json!(3.0));

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&plain);
    }
}
