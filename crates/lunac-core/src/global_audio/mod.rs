//! 全局 / 内部音频总开关（Global / Internal audio routing）。
//!
//! **它解决什么**：`tuning` 那条链只挂在「本机播放器」的样本流上；用户看视频 / 打游戏
//! 时声音不经过宿主，调音不生效。这里把 VB-Cable 虚拟声卡接进来，做一条**系统级回环**：
//!
//! ```text
//!  系统 / 浏览器 / 游戏 -> CABLE Input(播放) -> [VB-Cable] -> CABLE Output(录音)
//!      -> 本模块采集 -> tuning_engine::ChainRuntime -> 物理输出设备
//! ```
//!
//! 两条纪律：
//!   ① **绝不写回 CABLE Input**：输出设备列表里直接排掉所有 VB-Audio 播放端点，
//!      否则 CABLE Input -> CABLE Output -> CABLE Input 会立刻啸叫；
//!   ② **可停**：桥是独立线程 + `AtomicBool`，切回 `internal` 只置位并 join，
//!      不会留下一条还在往声卡写的僵尸流。
//!
//! 设备枚举走 `rodio::cpal`（与播放同一套 WASAPI），**无设备 / CI / 无头环境一律降级**
//! 成「空列表 + 一句 error」，绝不 panic。
//!
//! 下载器（VB-Cable 驱动包）是流式的：32KB 一块、每块都看取消位，`.part` 落盘，
//! 取消即删。解压复用 `plugin_market::extract_zip`（同一套越界路径防护）。
//!
//! **缓存优先**：驱动包与解压结果都留在 `<root>/cache/vbcable/`。重试时只要
//! `extracted/VBCABLE_Setup_x64.exe` 还在就直接安装，其次复用体积 / 魔数都合格的
//! `VBCABLE_Driver_Pack45.zip` 直接解压，只有两者都没有才重新下载。
//!
//! **UAC 提权**：`VBCABLE_Setup_x64.exe` 自己要求管理员权限，直接 `Command::new`
//! 会得到 `os error 740`（`ERROR_ELEVATION_REQUIRED`）。所以经 `powershell.exe`
//! 的 `Start-Process -Verb RunAs -Wait` 启动，宿主进程带 `CREATE_NO_WINDOW`：
//! 只弹 UAC，不闪黑框；用户拒绝授权时如实报错（而不是假装安装成功）。

use std::cell::UnsafeCell;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use rodio::cpal;
use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::cpal::{FromSample, Sample, SizedSample};
use serde::{Deserialize, Serialize};
use tuning_engine::chain::ChainRuntime;
use tuning_engine::convolution::Convolver;
use tuning_engine::spatial::{SpatialConfig, SpatialMode, SpatialVirtualizer};

use crate::tuning::{self, TuningShared};

/// VB-Cable 驱动包（官方固定地址，v1 同款）。
pub const VBCABLE_URL: &str =
    "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack45.zip";
/// 下载后的文件名（也是进度里的 `fileName`）。
pub const VBCABLE_ZIP: &str = "VBCABLE_Driver_Pack45.zip";
/// 流式下载块大小（每块都检查一次取消位）。
const DOWNLOAD_CHUNK: usize = 32 * 1024;
/// 缓存里「有效驱动包」的最小体积（官方包约 5MB；10KB 以下必然是错误页 / 半截文件）。
const MIN_CACHED_ZIP_BYTES: u64 = 10 * 1024;
/// 解压上限（驱动包不到 10MB，留足余量但挡住 zip 炸弹）。
const EXTRACT_MAX_BYTES: u64 = 256 * 1024 * 1024;
const EXTRACT_MAX_ENTRIES: usize = 4096;

const STAGE_IDLE: &str = "idle";
const STAGE_DOWNLOADING: &str = "downloading";
const STAGE_EXTRACTING: &str = "extracting";
const STAGE_INSTALLING: &str = "installing";
const STAGE_COMPLETED: &str = "completed";
const STAGE_CANCELLED: &str = "cancelled";
const STAGE_ERROR: &str = "error";

/// 测试 / CI 用：置 1 后把所有 VB-Cable 探测结果强制为「没装」，
/// 让「返回 409 VBCABLE_NOT_INSTALLED」这条分支可以确定性地跑到。
const FORCE_ABSENT_ENV: &str = "LUNAC_VBCABLE_FORCE_ABSENT";

// ── 缓冲 / 抖动控制 ──────────────────────────────────────────────────
//
// 全局回环是「采集 → DSP → 播放」两条独立时钟的流：VB-Cable 的采集时钟与物理
// DAC 的播放时钟永远差一点点。没有抖动缓冲时，这个 ppm 级差异会周期性地把
// 队列抽干（underrun 爆音）或撑爆（丢样本撕裂声道）。这里用三件事吸收它：
//   ① 预缓冲（priming）：先攒够 target 再出声；
//   ② PI 控制器微调重采样步长（±0.5%），让消费速率慢慢追上生产速率；
//   ③ 溢出时按整帧丢弃，绝不让 L/R 错位。
const PROFILE_STANDARD: &str = "standard";
const PROFILE_LOW_LATENCY: &str = "low_latency";
/// 标准档：25ms 目标填充 / 65ms 上限。
const STANDARD_TARGET_MS: u32 = 25;
const STANDARD_MAX_MS: u32 = 65;
/// 低延迟档：自适应水线从 14ms 起步，欠载 +2ms（封顶 22ms），
/// 连续 10 秒 0 欠载再缓慢 -1ms 回调至 14ms。
const LOW_LATENCY_TARGET_MS: u32 = 14;
const LOW_LATENCY_MAX_TARGET_MS: u32 = 22;
/// 低延迟档成功以定长小包（约 5.3ms）打开时的自适应水线：15ms 起步、封顶 24ms。
const LOW_LATENCY_FIXED_FLOOR_MS: u32 = 15;
const LOW_LATENCY_FIXED_CEIL_MS: u32 = 24;
/// 低延迟档回退系统默认缓冲（10ms 共享周期）时的水线：18ms 起步、封顶 28ms，
/// 避免 10ms 周期相位差反复抽干缓冲引发电流声与断流。
const LOW_LATENCY_DEFAULT_FLOOR_MS: u32 = 18;
const LOW_LATENCY_DEFAULT_CEIL_MS: u32 = 28;
const LOW_LATENCY_MAX_MS: u32 = 35;
/// 自适应水线步长与稳定窗。
const JITTER_STEP_UP_MS: u32 = 2;
const JITTER_STEP_DOWN_MS: u32 = 1;
const JITTER_STABLE_WINDOW: Duration = Duration::from_secs(10);
/// 无锁环形缓冲容量（2 的幂次 f32 样本数；96kHz 立体声约 340ms，足够覆盖 65ms 上限）。
const RING_CAPACITY: usize = 65_536;
/// 空间音效配置（`spatial.json`）轮询间隔：前端开关必须立即生效，又不破实时热路径。
const SPATIAL_POLL_INTERVAL: Duration = Duration::from_millis(400);
/// 欠载 / 恢复时的增益渐变长度（48kHz 下约 2.7ms）。
const FADE_FRAMES: u32 = 128;
const FADE_STEP: f32 = 1.0 / FADE_FRAMES as f32;
/// 时钟漂移控制器上限：±0.5%（跨采样率时用）。
const MAX_RATE_NUDGE: f64 = 0.005;
/// 同采样率（输入 == 输出）时的时钟漂移上限：±150 ppm。
///
/// 同名采样率**不代表同一个时钟**：VB-Cable 虚拟声卡的采集时钟与物理 DAC 的
/// 晶振通常差 20–100 ppm。±150 ppm 足以平稳吸收任何晶振差且完全不可闻；
/// 旧值 ±1500 ppm 配合大比例增益会产生 50–100Hz FM 颤音（电音）。
const SAME_RATE_MAX_RATE_NUDGE: f64 = 0.00015;
/// 同采样率死区比例：平滑填充水位落在目标 ±28% 内、且积分项足够小时，
/// 保持精确 1.0 步长直通 —— 稳态下零插值染色、零高频滚降。
const SAME_RATE_DEADBAND_RATIO: f64 = 0.28;
/// 填充水位指数移动平均系数（每次回调约 5–10ms ⇒ 约 0.5 秒时间常数）：
/// 彻底滤掉 10ms 输入突发与输出拉取之间的锯齿波动，只把真正的长期晶振漂移喂给 PI。
const FILL_EMA_ALPHA: f64 = 0.02;
/// PI 控制器比例 / 积分系数（温和跟踪长期漂移，杜绝回调级锯齿 FM 调制）。
const PI_KP: f64 = 0.0004;
const PI_KI: f64 = 0.00001;
/// 流错误后的固定等待（期间每 50ms 看一次停止位）。
const STREAM_RESTART_DELAY: Duration = Duration::from_millis(350);
/// 设备暂时不可用时的退避上限。
const STREAM_MAX_BACKOFF: Duration = Duration::from_secs(2);

// ── 子模块（纯内部拆分：路径与 `pub` 签名保持不变）─────────────────────

mod stream;
mod devices;
mod types;
mod config;
mod watch;
mod switch;
mod ownership;
mod bridge;
mod dsp;
mod api;
mod vbcable;

#[cfg(test)]
mod tests;

use self::stream::*;
pub use self::devices::*;
pub use self::types::*;
pub use self::config::*;
use self::watch::*;
pub use self::switch::*;
pub use self::ownership::*;
use self::bridge::*;
use self::dsp::*;
pub use self::api::*;
pub use self::vbcable::*;
