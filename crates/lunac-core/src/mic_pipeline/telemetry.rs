// 实时麦道的共享状态：电平 / 延迟遥测、配置版本号、错误槽。


use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};


/// 静音底（dBFS）。所有电平读数都夹在 [-60, +6]。
pub(super) const SILENCE_DB: f32 = -60.0;
/// 处理线程空闲轮询间隔（毫秒）。
pub(super) const MIC_ENGINE_POLL_MS: u64 = 3;

/// 配置版本号：`set_*` / 声纹录入状态变化时自增，实时线程据此热加载参数。
pub(super) static CONFIG_EPOCH: AtomicU64 = AtomicU64::new(1);

pub(super) fn bump_config_epoch() {
    CONFIG_EPOCH.fetch_add(1, Ordering::SeqCst);
}

pub(super) struct MicTelemetry {
    pub(super) running: AtomicBool,
    pub(super) input_level_db: AtomicU32,
    pub(super) output_level_db: AtomicU32,
    pub(super) latency_ms: AtomicU32,
    pub(super) underruns: AtomicU64,
    pub(super) xruns: AtomicU64,
    pub(super) generation: AtomicU64,
    pub(super) error: Mutex<Option<String>>,
}

pub(super) fn telemetry() -> &'static MicTelemetry {
    static TELEMETRY: OnceLock<MicTelemetry> = OnceLock::new();
    TELEMETRY.get_or_init(|| MicTelemetry {
        running: AtomicBool::new(false),
        input_level_db: AtomicU32::new(SILENCE_DB.to_bits()),
        output_level_db: AtomicU32::new(SILENCE_DB.to_bits()),
        latency_ms: AtomicU32::new(0.0_f32.to_bits()),
        underruns: AtomicU64::new(0),
        xruns: AtomicU64::new(0),
        generation: AtomicU64::new(0),
        error: Mutex::new(None),
    })
}

pub(super) fn store_db(slot: &AtomicU32, value: f32) {
    slot.store(value.clamp(SILENCE_DB, 6.0).to_bits(), Ordering::Relaxed);
}

pub(super) fn load_db(slot: &AtomicU32) -> f32 {
    f32::from_bits(slot.load(Ordering::Relaxed))
}

pub(super) fn publish_mic_levels(input_db: f32, output_db: f32, latency_ms: f32) {
    let telemetry = telemetry();
    store_db(&telemetry.input_level_db, input_db);
    store_db(&telemetry.output_level_db, output_db);
    telemetry
        .latency_ms
        .store(latency_ms.max(0.0).to_bits(), Ordering::Relaxed);
}

pub(super) struct TelemetrySnapshot {
    pub(super) running: bool,
    pub(super) input_level_db: f32,
    pub(super) output_level_db: f32,
    pub(super) latency_ms: f32,
    pub(super) underruns: u64,
    pub(super) xruns: u64,
    pub(super) error: Option<String>,
}

pub(super) fn telemetry_snapshot() -> TelemetrySnapshot {
    let telemetry = telemetry();
    TelemetrySnapshot {
        running: telemetry.running.load(Ordering::SeqCst),
        input_level_db: load_db(&telemetry.input_level_db),
        output_level_db: load_db(&telemetry.output_level_db),
        latency_ms: f32::from_bits(telemetry.latency_ms.load(Ordering::Relaxed)),
        underruns: telemetry.underruns.load(Ordering::Relaxed),
        xruns: telemetry.xruns.load(Ordering::Relaxed),
        error: telemetry
            .error
            .lock()
            .ok()
            .and_then(|slot| slot.clone()),
    }
}

pub(super) fn reset_telemetry_idle() {
    let telemetry = telemetry();
    telemetry.running.store(false, Ordering::SeqCst);
    store_db(&telemetry.input_level_db, SILENCE_DB);
    store_db(&telemetry.output_level_db, SILENCE_DB);
    telemetry.latency_ms.store(0.0_f32.to_bits(), Ordering::Relaxed);
}

pub(super) fn set_engine_error(message: Option<String>) {
    if let Ok(mut slot) = telemetry().error.lock() {
        *slot = message;
    }
}
