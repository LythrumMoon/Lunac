// core-agent/src/tools_cron.rs
// Batch 7（从 `tools.rs` 纯机械拆出，零行为变更）：定时任务 CronCreate / CronDelete / CronList
// 与它们共用的跨进程锁 / 原子写 / id 生成（`tools_tasks.rs` 复用同一套）。
//
// 下面全部代码逐字来自 `tools.rs`，逻辑 / 错误文案 / 输出格式一字未改；
// `tools.rs` 通过 `pub(crate) use crate::tools_cron::*;` 原样再导出。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Value};

use crate::tools::{normalize, str_arg, Ctx};

// ── 定时任务：CronCreate / CronDelete / CronList（2026-10-17 阶段 1）──
//
// 数据契约（跨 crate 约定，详见 docs/todo.md §3-1d）：
//   · `cron.json`       job 定义，**只有 agent 侧的 CronCreate / CronDelete 写**；
//   · `cron-state.json` 运行态，**只有宿主调度器写**（agent 只读，用于 CronList 合并）；
//   · `cron.lock`       两个写者共用的跨进程锁（create_new 获取 + 超时重试 + 释放即删）。
// 路径的唯一真相源是宿主的 `storage::cron_dir()`；agent 只认 `LUNAC_CRON_DIR`，不猜路径。
//
// 单写者与锁并不冲突：锁保护的是「读 → 改 → 原子替换」这段临界区 —— 防止同一进程内的
// 并发调用（以及未来可能的第二个写者）丢更新；当前每个文件仍只有一个写者。
// 原子写 = 同目录 `*.json.tmp` + rename；Windows rename 不覆盖已存在文件，故冲突时先删旧
// 再改名（仍在锁内，读者看到的要么是旧文件、要么是新文件）。

/// `CronList` 预览的 prompt 字符上限。
pub(crate) const CRON_PROMPT_PREVIEW_CHARS: usize = 200;
/// 阶段 1 采纳的默认值 / 硬上限（与宿主 `cron.rs` 的调度器常量**同一口径**）。
pub(crate) const CRON_MIN_EVERY_MINUTES: u64 = 15;
pub(crate) const CRON_MAX_EVERY_MINUTES: u64 = 1440;
pub(crate) const CRON_DEFAULT_MAX_RUNS_PER_DAY: u64 = 12;
pub(crate) const CRON_HARD_MAX_RUNS_PER_DAY: u64 = 48;
pub(crate) const CRON_MAX_JOBS: usize = 20;
pub(crate) const CRON_MAX_PROMPT_CHARS: usize = 8000;
/// 锁等待上限与「陈旧锁」判定（进程崩溃留下的锁文件可在 30s 后被接管）。
pub(crate) const CRON_LOCK_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const CRON_LOCK_STALE: Duration = Duration::from_secs(30);
/// `schedulerAlive` 的心跳窗口（宿主每 30s 写一次 heartbeatAt）。
pub(crate) const CRON_ALIVE_WINDOW_MS: u64 = 90_000;

/// CronCreate 成功后回给模型的边界说明（用户已裁定：宿主不在就不跑、每次是新会话、
/// 需审批的工具会被拒）。
pub(crate) const CRON_CREATE_WARNING: &str = "The host application must be running for this job to run \
    (there is no OS-level scheduler). Every run is a fresh read-only session with no \
    conversation context, so the prompt must be self-contained. Tools that need approval \
    (writes, shells, web access, subagents, cron tools) are denied; only read-only tools are \
    available. Daily caps and a 10-minute wall-clock deadline apply.";

/// 一个 cron 文件的读取结果（缺失与损坏分开，给模型一个可据以行动的 `reason`）。
pub(crate) enum CronFile {
    Missing,
    Invalid(String),
    Value(Value),
}

pub(crate) fn read_cron_file(path: &Path) -> CronFile {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => CronFile::Missing,
        Err(e) => CronFile::Invalid(e.to_string()),
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(v) => CronFile::Value(v),
            Err(e) => CronFile::Invalid(e.to_string()),
        },
    }
}

/// 定义文件的 job 数组：接受 `{ "jobs": [...] }`（正式形态）与裸数组（手写夹具容错）。
pub(crate) fn cron_jobs_of(v: &Value) -> Option<Vec<Value>> {
    v.get("jobs")
        .and_then(Value::as_array)
        .or_else(|| v.as_array())
        .cloned()
}

/// 把定义 + 运行态合并成给模型 / UI 的视图（纯函数，便于单测）。
///
/// 阶段 1 追加：`nextRunAt` / `nextRunAtLocal` / `consecutiveFailures` / `autoDisabled` /
/// `todayRuns` / `heartbeatAt`（都来自宿主的 `cron-state.json`；缺失时给安全默认值）。
pub(crate) fn cron_merge_jobs(jobs: Vec<Value>, state_jobs: &Value, include_disabled: bool) -> Vec<Value> {
    let state_jobs = state_jobs.get("jobs");
    jobs.into_iter()
        .filter_map(|job| {
            let mut obj = job.as_object()?.clone();
            let id = obj.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            if !include_disabled && !enabled {
                return None;
            }
            obj.insert("enabled".into(), json!(enabled));

            let prompt = obj.get("prompt").and_then(Value::as_str).unwrap_or("");
            let prompt_chars = prompt.chars().count();
            obj.insert(
                "prompt".into(),
                json!(prompt.chars().take(CRON_PROMPT_PREVIEW_CHARS).collect::<String>()),
            );
            obj.insert("promptChars".into(), json!(prompt_chars));
            obj.insert(
                "promptTruncated".into(),
                json!(prompt_chars > CRON_PROMPT_PREVIEW_CHARS),
            );

            let st = state_jobs.and_then(|j| j.get(&id));
            let pick = |key: &str| st.and_then(|s| s.get(key)).cloned();
            obj.insert(
                "lastRunAt".into(),
                pick("lastRunAt").unwrap_or(Value::Null),
            );
            obj.insert(
                "nextRunAt".into(),
                pick("nextRunAt").unwrap_or(Value::Null),
            );
            obj.insert(
                "nextRunAtLocal".into(),
                pick("nextRunAtLocal").unwrap_or_else(|| json!("")),
            );
            obj.insert(
                "lastStatus".into(),
                pick("lastStatus").unwrap_or_else(|| json!("never")),
            );
            obj.insert("lastSummary".into(), pick("lastSummary").unwrap_or_else(|| json!("")));
            obj.insert("lastError".into(), pick("lastError").unwrap_or_else(|| json!("")));
            obj.insert(
                "runCount".into(),
                pick("runCount").unwrap_or_else(|| json!(0)),
            );
            obj.insert(
                "failureCount".into(),
                pick("failureCount").unwrap_or_else(|| json!(0)),
            );
            obj.insert(
                "consecutiveFailures".into(),
                pick("consecutiveFailures").unwrap_or_else(|| json!(0)),
            );
            obj.insert(
                "autoDisabled".into(),
                pick("autoDisabled").unwrap_or(Value::Bool(false)),
            );
            obj.insert(
                "todayRuns".into(),
                pick("todayRuns").unwrap_or_else(|| json!(0)),
            );
            Some(Value::Object(obj))
        })
        .collect()
}

pub(crate) fn cron_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// job / task id 的生成规则：`<prefix>_` + 8 位小写十六进制。
///
/// 不做 UUID 依赖：时间戳 + pid + 进程内序号混合后取 32 位即可满足本地唯一性；
/// 同一毫秒内多次创建靠序号区分。
pub(crate) fn local_id(prefix: &str) -> String {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed) as u32;
    let mixed = (cron_now_ms() as u32)
        .wrapping_mul(2_654_435_761)
        ^ (std::process::id()).rotate_left(16)
        ^ seq.wrapping_mul(40_503);
    format!("{prefix}_{mixed:08x}")
}

pub(crate) fn cron_new_id() -> String {
    local_id("cron")
}

pub(crate) fn task_new_id() -> String {
    local_id("task")
}

/// 严格解析 `HH:MM`（24 小时制、两位时 + 两位分）。
pub(crate) fn cron_parse_hhmm(at: &str) -> Result<(u32, u32), String> {
    let b = at.as_bytes();
    if b.len() != 5 || b[2] != b':' {
        return Err(format!("\"at\" must be a local time in HH:MM form (got {at:?})"));
    }
    if !b[..2].iter().all(u8::is_ascii_digit) || !b[3..].iter().all(u8::is_ascii_digit) {
        return Err(format!("\"at\" must be digits in HH:MM form (got {at:?})"));
    }
    let hour: u32 = at[..2].parse().map_err(|_| format!("invalid hour in {at:?}"))?;
    let minute: u32 = at[3..].parse().map_err(|_| format!("invalid minute in {at:?}"))?;
    if hour > 23 || minute > 59 {
        return Err(format!("\"at\" is out of range (got {at:?}, expected 00:00..23:59)"));
    }
    Ok((hour, minute))
}

/// 校验并规范化 `schedule`（阶段 1 只有两种简化形式，不解析 cron 表达式）。
pub(crate) fn cron_validate_schedule(v: &Value) -> Result<Value, String> {
    let kind = v
        .get("kind")
        .and_then(Value::as_str)
        .ok_or("schedule.kind is required (\"every\" or \"daily\")")?;
    match kind {
        "every" => {
            let n = v
                .get("everyMinutes")
                .and_then(Value::as_u64)
                .ok_or("schedule.everyMinutes is required for kind \"every\"")?;
            if !(CRON_MIN_EVERY_MINUTES..=CRON_MAX_EVERY_MINUTES).contains(&n) {
                return Err(format!(
                    "schedule.everyMinutes must be between {CRON_MIN_EVERY_MINUTES} and \
                     {CRON_MAX_EVERY_MINUTES} minutes (got {n})"
                ));
            }
            Ok(json!({ "kind": "every", "everyMinutes": n }))
        }
        "daily" => {
            let at = v
                .get("at")
                .and_then(Value::as_str)
                .ok_or("schedule.at is required for kind \"daily\"")?;
            let (hour, minute) = cron_parse_hhmm(at)?;
            Ok(json!({ "kind": "daily", "at": format!("{hour:02}:{minute:02}") }))
        }
        other => Err(format!(
            "schedule.kind must be \"every\" or \"daily\" (got {other:?})"
        )),
    }
}

/// 定时任务存储目录（只认宿主注入的 `LUNAC_CRON_DIR`，绝不猜路径）。
pub(crate) fn cron_store_dir() -> Result<PathBuf, String> {
    match std::env::var("LUNAC_CRON_DIR") {
        Ok(d) if !d.trim().is_empty() => Ok(PathBuf::from(d.trim())),
        _ => Err("cron store is not configured: LUNAC_CRON_DIR is not set".into()),
    }
}

/// 读 `cron.json` 并归一成 `{version, jobs}`；`None` = 文件不存在且 `missing_ok`。
///
/// 损坏时**拒绝覆盖**：返回可读错误，让模型 / 用户先修好文件，而不是静默清空他们的定义。
pub(crate) fn cron_read_defs(dir: &Path, missing_ok: bool) -> Result<Option<Value>, String> {
    match read_cron_file(&dir.join("cron.json")) {
        CronFile::Missing => Ok(if missing_ok {
            Some(json!({ "version": 1, "jobs": [] }))
        } else {
            None
        }),
        CronFile::Invalid(e) => Err(format!(
            "cron.json is corrupt ({e}); refusing to modify it. Ask the user to fix or remove it."
        )),
        CronFile::Value(v) => {
            if v.get("jobs").and_then(Value::as_array).is_some() {
                Ok(Some(v))
            } else if v.as_array().is_some() {
                Ok(Some(json!({ "version": 1, "jobs": v })))
            } else {
                Err("cron.json must be an object with a \"jobs\" array (or a bare array)".into())
            }
        }
    }
}

/// 原子写：同目录 tmp 后 rename；Windows 上 rename 不覆盖，冲突时删旧再改名。
pub(crate) fn write_json_atomic(path: &Path, root: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(root).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|e| format!("写 {} 失败: {e}", tmp.display()))?;
    if let Err(first) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(path);
        fs::rename(&tmp, path).map_err(|e| {
            format!(
                "提交 {} 失败: {e}（首次 rename: {first}）",
                path.display()
            )
        })?;
    }
    Ok(())
}

/// 跨进程锁：`<dir>\<name>`（`create_new` 获取 + 超时重试；释放即删）。
/// 陈旧锁（进程崩溃遗留超过 30s）会被接管，避免一次崩溃永久堵死任务存储。
pub(crate) struct StoreLock {
    path: PathBuf,
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub(crate) fn acquire_store_lock(dir: &Path, name: &str) -> Result<StoreLock, String> {
    let path = dir.join(name);
    let deadline = Instant::now() + CRON_LOCK_TIMEOUT;
    loop {
        match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                let _ = write!(f, "pid={} at={}", std::process::id(), cron_now_ms());
                return Ok(StoreLock { path });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let stale = fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .map(|age| age > CRON_LOCK_STALE)
                    .unwrap_or(false);
                if stale {
                    crate::log::warn(format!("{name} 已陈旧（>30s），接管"));
                    let _ = fs::remove_file(&path);
                    continue;
                }
                if Instant::now() >= deadline {
                    return Err(format!(
                        "store is busy: could not acquire {} within {}s",
                        path.display(),
                        CRON_LOCK_TIMEOUT.as_secs()
                    ));
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("创建 {} 失败: {e}", path.display())),
        }
    }
}

pub(crate) fn cron_acquire_lock(dir: &Path) -> Result<StoreLock, String> {
    acquire_store_lock(dir, "cron.lock")
}

/// `CronCreate`：校验入参 → 锁内读改写 `cron.json`（原子替换）→ 回合并视图。
pub(crate) fn cron_create(ctx: &Ctx, input: &Value) -> Result<String, String> {
    // 用户裁定：强制要求已配置工作区（否则无人值守的读会越出默认 transStorage）。
    let workspace_configured = std::env::var("LUNAC_WORKSPACE_LOCKED")
        .map(|v| v.trim() == "1")
        .unwrap_or(false);
    if !workspace_configured {
        return Err(
            "CronCreate requires a configured workspace: set an agent workspace in Lunac \
             settings first. Without one, scheduled runs would read the default temp storage, \
             which is not a meaningful working area."
                .into(),
        );
    }

    let schedule = cron_validate_schedule(
        input
            .get("schedule")
            .ok_or("missing required parameter \"schedule\"")?,
    )?;

    let prompt = input
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .ok_or("missing required parameter \"prompt\"")?
        .to_string();
    let prompt_chars = prompt.chars().count();
    if prompt_chars == 0 || prompt_chars > CRON_MAX_PROMPT_CHARS {
        return Err(format!(
            "prompt must be 1..{CRON_MAX_PROMPT_CHARS} characters (got {prompt_chars})"
        ));
    }
    // CMD-085：本地凭据扫描（`content_safety`）已删除；cron prompt 仍会落盘并每次重放，
    // 但内容检查改由用户在审批卡上审阅（不再在工具侧做正则判定）。

    // 阶段 1 只支持 global（pet 作用域需要单发消息带 source:"pet"，留到阶段 2）。
    let scope = input.get("scope").and_then(Value::as_str).unwrap_or("global");
    if scope == "pet" {
        return Err(
            "scope \"pet\" is not supported in phase 1: pet-scoped runs need a pet message \
             source to select the pet memory scope. Use \"global\" (the default)."
                .into(),
        );
    }
    if scope != "global" {
        return Err(format!("scope must be \"global\" in phase 1 (got {scope:?})"));
    }

    // 阶段 1 只接受空或当前工作区（配置工作区时 agent 的 cwd 就是它）。
    let workspace = input
        .get("workspace")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if !workspace.is_empty() {
        let given = normalize(Path::new(&workspace));
        let cwd = normalize(&ctx.cwd);
        // Windows 路径大小写不敏感；把 `/` 归一成 `\`，避免同一个目录因分隔符不同被拒。
        let same = given.to_string_lossy().replace('/', "\\").to_lowercase()
            == cwd.to_string_lossy().replace('/', "\\").to_lowercase();
        if !same {
            return Err(format!(
                "workspace must be empty or the current workspace ({}) in phase 1 (got {workspace})",
                ctx.cwd.display()
            ));
        }
    }

    let notify = input.get("notify").and_then(Value::as_str).unwrap_or("toast");
    if !matches!(notify, "none" | "toast" | "sound" | "toast_sound") {
        return Err(format!(
            "notify must be one of none / toast / sound / toast_sound (got {notify:?})"
        ));
    }

    let max_runs = input
        .get("maxRunsPerDay")
        .and_then(Value::as_u64)
        .unwrap_or(CRON_DEFAULT_MAX_RUNS_PER_DAY);
    if !(1..=CRON_HARD_MAX_RUNS_PER_DAY).contains(&max_runs) {
        return Err(format!(
            "maxRunsPerDay must be between 1 and {CRON_HARD_MAX_RUNS_PER_DAY} (got {max_runs})"
        ));
    }

    let enabled = input.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let job = json!({
        "id": cron_new_id(),
        "schedule": schedule,
        "prompt": prompt,
        "enabled": enabled,
        "createdAt": cron_now_ms(),
        "scope": "global",
        "workspace": workspace,
        "notify": notify,
        "maxRunsPerDay": max_runs,
        // 「无人值守可写」（2026-10-27，阶段 2B）：**恒 false**，模型不能自己开。
        // 只有用户在任务列表里逐 job 显式授权（宿主 `cron_set_write_access`）才会变成 true。
        "writeAccess": false,
    });

    let dir = cron_store_dir()?;
    fs::create_dir_all(&dir).map_err(|e| format!("创建 cron 目录失败: {e}"))?;
    let _lock = cron_acquire_lock(&dir)?;
    let mut root = cron_read_defs(&dir, true)?.unwrap_or_else(|| json!({ "version": 1, "jobs": [] }));
    let jobs = root
        .get_mut("jobs")
        .and_then(Value::as_array_mut)
        .ok_or("cron.json: \"jobs\" is not an array")?;
    if jobs.len() >= CRON_MAX_JOBS {
        return Err(format!(
            "cron job limit reached: at most {CRON_MAX_JOBS} jobs are allowed (currently {})",
            jobs.len()
        ));
    }
    jobs.push(job.clone());
    write_json_atomic(&dir.join("cron.json"), &root)?;
    drop(_lock);

    let view = cron_merge_jobs(vec![job], &json!({}), true)
        .pop()
        .unwrap_or(Value::Null);
    Ok(json!({
        "ok": true,
        "job": view,
        "warning": CRON_CREATE_WARNING,
    })
    .to_string())
}

/// `CronDelete`：幂等删除（不存在也返回成功），锁内读改写 + 原子替换。
pub(crate) fn cron_delete(input: &Value) -> Result<String, String> {
    let id = str_arg(input, "id")?.trim().to_string();
    if id.is_empty() {
        return Err("\"id\" must not be empty".into());
    }
    let dir = cron_store_dir()?;
    fs::create_dir_all(&dir).map_err(|e| format!("创建 cron 目录失败: {e}"))?;
    let _lock = cron_acquire_lock(&dir)?;
    let Some(mut root) = cron_read_defs(&dir, true)? else {
        return Ok(json!({ "ok": true, "deleted": false, "alreadyGone": true }).to_string());
    };
    let jobs = root
        .get_mut("jobs")
        .and_then(Value::as_array_mut)
        .ok_or("cron.json: \"jobs\" is not an array")?;
    let before = jobs.len();
    jobs.retain(|j| j.get("id").and_then(Value::as_str) != Some(id.as_str()));
    let deleted = jobs.len() != before;
    if deleted {
        write_json_atomic(&dir.join("cron.json"), &root)?;
    }
    drop(_lock);
    Ok(json!({
        "ok": true,
        "deleted": deleted,
        "alreadyGone": !deleted,
        "id": id,
    })
    .to_string())
}

/// `CronList` 的入口：输出**始终是 JSON 文本**；缺失 / 损坏用 `reason` 表达，不 panic。
pub(crate) fn cron_list(input: &Value) -> Result<String, String> {
    let include_disabled = input
        .get("includeDisabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let enabled_filter = input.get("enabled").and_then(Value::as_bool);
    // `enabled:false` 要能列出被禁用的 job ⇒ 有显式过滤时先合并全部再筛。
    let merge_disabled = include_disabled || enabled_filter.is_some();

    let dir = match cron_store_dir() {
        Ok(d) => d,
        Err(e) => {
            return Ok(json!({
                "ok": false,
                "reason": "not_configured",
                "error": e,
                "schedulerAlive": false,
                "jobs": [],
            })
            .to_string())
        }
    };

    let defs = read_cron_file(&dir.join("cron.json"));
    let state = read_cron_file(&dir.join("cron-state.json"));
    let (defs_tag, state_tag) = (
        match &defs {
            CronFile::Missing => "missing",
            CronFile::Invalid(_) => "invalid",
            CronFile::Value(_) => "ok",
        },
        match &state {
            CronFile::Missing => "missing",
            CronFile::Invalid(_) => "invalid",
            CronFile::Value(_) => "ok",
        },
    );

    let state_value = match &state {
        CronFile::Value(s) => s.clone(),
        _ => json!({}),
    };
    // 宿主每 30s 写一次心跳；90s 内算「调度器在跑」（与宿主 schedulerAlive 同口径）。
    let scheduler_alive = state_value
        .get("heartbeatAt")
        .and_then(Value::as_u64)
        .map(|h| cron_now_ms().saturating_sub(h) <= CRON_ALIVE_WINDOW_MS)
        .unwrap_or(false);

    let (mut jobs, ok, reason) = match defs {
        CronFile::Missing => (Vec::new(), false, Some(json!("missing"))),
        CronFile::Invalid(e) => {
            crate::log::warn(format!("CronList: cron.json 解析失败: {e}"));
            (Vec::new(), false, Some(json!("invalid")))
        }
        CronFile::Value(v) => match cron_jobs_of(&v) {
            Some(jobs) => (
                cron_merge_jobs(jobs, &state_value, merge_disabled),
                true,
                None,
            ),
            None => (Vec::new(), false, Some(json!("invalid"))),
        },
    };
    if let Some(want) = enabled_filter {
        jobs.retain(|j| j.get("enabled").and_then(Value::as_bool).unwrap_or(true) == want);
    }

    let count = jobs.len();
    let mut out = json!({
        "ok": ok,
        "schedulerAlive": scheduler_alive,
        "defs": defs_tag,
        "state": state_tag,
        "count": count,
        "jobs": jobs,
    });
    if let Some(reason) = reason {
        out["reason"] = reason;
    }
    Ok(out.to_string())
}

