//! Silent auto-evolve trigger and local-date helpers.

use super::*;

/// Slice S1a：自动静默反思的最小间隔（秒），防高频重复跑。
pub(super) const AUTO_EVOLVE_MIN_GAP_SECS: u64 = 300;
/// 上次自动反思的 unix 秒（0 = 本进程还没跑过）。
pub(super) static LAST_AUTO_EVOLVE_SECS: AtomicU64 = AtomicU64::new(0);

/// 当前 unix 秒。
pub(super) fn now_secs_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// `config/ai/ai.json` 的 `chat.selfEvolve` 开关（默认开启，仅当显式设为 `false` 时关闭）。
pub(super) fn auto_evolve_enabled(root: &Path) -> bool {
    let path = root.join("config").join("ai").join("ai.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|value| {
            value
                .get("chat")
                .and_then(|chat| chat.get("selfEvolve"))
                .and_then(Value::as_bool)
        })
        .unwrap_or(true)
}

/// Slice S1a：普通 AI 会话收尾时的静默自动反思。
///
/// 只有 `chat.selfEvolve == true` 且距上次 ≥ 300 秒才真的起后台线程；线程里先走
/// `mind_graph::distill_recent_sessions` 提炼待审建议，再按 `routes/mind.rs` 同口径
/// 跑 `self_learning::reflect_from_telemetry` 落盘更新策略。失败全部静默忽略。
pub(super) fn maybe_auto_evolve(root: &Path) {
    if !auto_evolve_enabled(root) {
        return;
    }
    let now = now_secs_epoch();
    let last = LAST_AUTO_EVOLVE_SECS.load(Ordering::SeqCst);
    if last != 0 && now.saturating_sub(last) < AUTO_EVOLVE_MIN_GAP_SECS {
        return;
    }
    // 抢闸：并发收尾的多条会话只允许一条真的跑。
    if LAST_AUTO_EVOLVE_SECS
        .compare_exchange(last, now, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let root_clone = root.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("lunac-auto-evolve".to_string())
        .spawn(move || {
            use lunac_agent::self_learning as sl;
            let _ = lunac_core::mind_graph::distill_recent_sessions(&root_clone, 6);
            let records = sl::load_telemetry_records(&root_clone);
            let existing = sl::load_policies(&root_clone);
            let learned = sl::reflect_from_telemetry(&records, &existing, now_millis());
            let _ = sl::save_policies(&root_clone, &learned);
            // 若满足 24 小时睡眠冷却，顺手执行一次安全可回滚的「做梦整理」。
            if lunac_core::mind_dream::dream_due(&root_clone) {
                let _ = lunac_core::mind_dream::run_dream_cycle(&root_clone);
            }
        });
    if spawned.is_err() {
        // 线程都没起来：把闸门退回上一次的时间戳，别白白空等 300 秒。
        LAST_AUTO_EVOLVE_SECS.store(last, Ordering::SeqCst);
    }
}

/// 本地日期 `YYYY-MM-DD`（与 `usage::read_log` 的分片键同口径）。
///
/// 东八区等非 UTC 时区必须取本地日期，否则晚上 8 点后的一轮会被记到「明天」，
/// 面板当天看不到。Win32 `GetLocalTime` 的取法与 `cron::local_offset_minutes` 一致。
#[cfg(windows)]
pub(super) fn local_today() -> String {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTimeParts {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(out: *mut SystemTimeParts);
    }
    let mut now = SystemTimeParts::default();
    unsafe {
        GetLocalTime(&mut now);
    }
    format!("{:04}-{:02}-{:02}", now.year, now.month, now.day)
}

#[cfg(not(windows))]
pub(super) fn local_today() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    // Howard Hinnant 的 civil_from_days。
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}
