// core-agent/src/tools_tasks.rs
// Batch 7（从 `tools.rs` 纯机械拆出，零行为变更）：通用后台任务队列
// TaskEnqueue / TaskList / TaskCancel。
//
// 下面全部代码逐字来自 `tools.rs`，逻辑 / 错误文案 / 输出格式一字未改；
// `tools.rs` 通过 `pub(crate) use crate::tools_tasks::*;` 原样再导出。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::tools::Ctx;
use crate::tools_cron::{
    acquire_store_lock, cron_now_ms, read_cron_file, task_new_id, write_json_atomic, CronFile,
};

// ── 通用后台任务队列：TaskEnqueue / TaskList / TaskCancel（2026-10-22，S2）──
//
// 数据契约（与宿主 `task_queue.rs` 共用）：
//   · `queue.json` = `{version, items:[...]}`；agent 侧只写「入队 / 取消」，宿主 worker
//     写 running / done / failed / round / sessionId / summary；
//   · `queue.lock` 跨进程锁（与 `cron.lock` 同一套 create_new + 超时重试 + 陈旧接管）。
// 路径只认宿主注入的 `LUNAC_TASKS_DIR`（与 `LUNAC_CRON_DIR` 同一个 `ModuleData\tasks`）。
//
// 安全边界：任务由宿主以**只读档**执行（宿主侧固定 plan + 裁写类工具），
// agent 这里只负责校验 / 落盘 / 读状态，不执行任何任务。

pub(crate) const TASK_MAX_ITEMS: usize = 20;
pub(crate) const TASK_DEFAULT_ROUNDS: u64 = 5;
pub(crate) const TASK_HARD_ROUNDS: u64 = 20;
pub(crate) const TASK_MAX_PROMPT_CHARS: usize = 8000;
pub(crate) const TASK_PREVIEW_CHARS: usize = 200;

pub(crate) const TASK_ENQUEUE_WARNING: &str = "The host application must be running for this task to run. \
    It runs read-only in the background, one task at a time; later rounds continue the same \
    session until the todo list is finished or maxRounds is reached. Tools that need approval \
    (writes, shells, web access, subagents, cron/task tools) are denied. Each round has a \
    10-minute wall-clock deadline.";

pub(crate) fn task_store_dir() -> Result<PathBuf, String> {
    match std::env::var("LUNAC_TASKS_DIR") {
        Ok(d) if !d.trim().is_empty() => Ok(PathBuf::from(d.trim())),
        _ => Err("task queue is not configured: LUNAC_TASKS_DIR is not set".into()),
    }
}

/// 读 `queue.json` 并归一成 `{version, items}`；`missing_ok` 时缺失给空队列。
pub(crate) fn task_read_queue(dir: &Path, missing_ok: bool) -> Result<Option<Value>, String> {
    match read_cron_file(&dir.join("queue.json")) {
        CronFile::Missing => Ok(if missing_ok {
            Some(json!({ "version": 1, "items": [] }))
        } else {
            None
        }),
        CronFile::Invalid(e) => Err(format!(
            "queue.json is corrupt ({e}); refusing to modify it. Ask the user to fix or remove it."
        )),
        CronFile::Value(v) => {
            if v.get("items").and_then(Value::as_array).is_some() {
                Ok(Some(v))
            } else if v.as_array().is_some() {
                Ok(Some(json!({ "version": 1, "items": v })))
            } else {
                Err("queue.json must be an object with an \"items\" array (or a bare array)".into())
            }
        }
    }
}

/// `TaskList` 的视图（纯函数，便于单测）：预览 prompt、按 includeFinished 过滤。
pub(crate) fn task_list_view(items: Vec<Value>, include_finished: bool) -> Vec<Value> {
    items
        .into_iter()
        .filter_map(|item| {
            let mut obj = item.as_object()?.clone();
            let status = obj.get("status").and_then(Value::as_str).unwrap_or("pending");
            if !include_finished && matches!(status, "done" | "failed" | "cancelled") {
                return None;
            }
            let prompt = obj.get("prompt").and_then(Value::as_str).unwrap_or("");
            let chars = prompt.chars().count();
            obj.insert(
                "prompt".into(),
                json!(prompt.chars().take(TASK_PREVIEW_CHARS).collect::<String>()),
            );
            obj.insert("promptChars".into(), json!(chars));
            obj.insert("promptTruncated".into(), json!(chars > TASK_PREVIEW_CHARS));
            Some(Value::Object(obj))
        })
        .collect()
}

pub(crate) fn task_enqueue(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let workspace_configured = std::env::var("LUNAC_WORKSPACE_LOCKED")
        .map(|v| v.trim() == "1")
        .unwrap_or(false);
    if !workspace_configured {
        return Err(
            "TaskEnqueue requires a configured workspace: set an agent workspace in Lunac \
             settings first. Background tasks must run against a real working area."
                .into(),
        );
    }

    let prompt = input
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .ok_or("missing required parameter \"prompt\"")?
        .to_string();
    let prompt_chars = prompt.chars().count();
    if prompt_chars == 0 || prompt_chars > TASK_MAX_PROMPT_CHARS {
        return Err(format!(
            "prompt must be 1..{TASK_MAX_PROMPT_CHARS} characters (got {prompt_chars})"
        ));
    }
    // CMD-085：本地凭据扫描（`content_safety`）已删除；任务 prompt 的内容检查改由用户
    // 在审批卡上审阅。

    let max_rounds = input
        .get("maxRounds")
        .and_then(Value::as_u64)
        .unwrap_or(TASK_DEFAULT_ROUNDS);
    if !(1..=TASK_HARD_ROUNDS).contains(&max_rounds) {
        return Err(format!(
            "maxRounds must be between 1 and {TASK_HARD_ROUNDS} (got {max_rounds})"
        ));
    }

    let dir = task_store_dir()?;
    let _lock = acquire_store_lock(&dir, "queue.lock")?;
    let mut root = task_read_queue(&dir, true)?.unwrap_or_else(|| json!({"version":1,"items":[]}));
    let items = root
        .get_mut("items")
        .and_then(Value::as_array_mut)
        .ok_or("queue.json 的 items 不是数组")?;
    if items.len() >= TASK_MAX_ITEMS {
        return Err(format!(
            "task queue is full ({TASK_MAX_ITEMS} items); wait for some to finish or cancel one"
        ));
    }
    let id = task_new_id();
    let now = cron_now_ms();
    items.push(json!({
        "id": id,
        "prompt": prompt,
        "cwd": ctx.cwd.to_string_lossy(),
        "maxRounds": max_rounds,
        "status": "pending",
        "round": 0,
        "createdAt": now,
        "updatedAt": now,
        "sessionId": "",
        "summary": "",
        "error": "",
    }));
    let position = items.len();
    write_json_atomic(&dir.join("queue.json"), &root)?;
    drop(_lock);
    Ok(json!({
        "ok": true,
        "id": id,
        "status": "pending",
        "queuePosition": position,
        "maxRounds": max_rounds,
        "note": TASK_ENQUEUE_WARNING,
    })
    .to_string())
}

pub(crate) fn task_list(input: &Value) -> Result<String, String> {
    let include_finished = input
        .get("includeFinished")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let dir = match task_store_dir() {
        Ok(d) => d,
        Err(e) => {
            return Ok(json!({
                "ok": false,
                "reason": "not_configured",
                "error": e,
                "items": [],
            })
            .to_string())
        }
    };
    let (items, ok, reason) = match task_read_queue(&dir, true) {
        Ok(Some(v)) => (
            v.get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            true,
            None,
        ),
        Ok(None) => (Vec::new(), false, Some(json!("missing"))),
        Err(e) => {
            crate::log::warn(format!("TaskList: queue.json 不可用: {e}"));
            (Vec::new(), false, Some(json!("invalid")))
        }
    };
    let total = items.len();
    let views = task_list_view(items, include_finished);
    let pending = views
        .iter()
        .filter(|i| i.get("status").and_then(Value::as_str) == Some("pending"))
        .count();
    let running = views
        .iter()
        .filter(|i| i.get("status").and_then(Value::as_str) == Some("running"))
        .count();
    let mut out = json!({
        "ok": ok,
        "count": views.len(),
        "total": total,
        "pending": pending,
        "running": running,
        "items": views,
    });
    if let Some(reason) = reason {
        out["reason"] = reason;
    }
    Ok(out.to_string())
}

pub(crate) fn task_cancel(input: &Value) -> Result<String, String> {
    let id = input
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("missing required parameter \"id\"")?
        .to_string();
    let dir = task_store_dir()?;
    let _lock = acquire_store_lock(&dir, "queue.lock")?;
    let mut root = task_read_queue(&dir, true)?.unwrap_or_else(|| json!({"version":1,"items":[]}));
    let items = root
        .get_mut("items")
        .and_then(Value::as_array_mut)
        .ok_or("queue.json 的 items 不是数组")?;
    let Some(index) = items
        .iter()
        .position(|i| i.get("id").and_then(Value::as_str) == Some(id.as_str()))
    else {
        drop(_lock);
        return Ok(json!({
            "ok": true,
            "cancelled": false,
            "alreadyGone": true,
            "id": id,
        })
        .to_string());
    };
    let status = items[index]
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    match status.as_str() {
        "pending" => {
            items[index]["status"] = json!("cancelled");
            items[index]["updatedAt"] = json!(cron_now_ms());
            items[index]["finishedAt"] = json!(cron_now_ms());
            write_json_atomic(&dir.join("queue.json"), &root)?;
            drop(_lock);
            Ok(json!({
                "ok": true,
                "cancelled": true,
                "alreadyGone": false,
                "id": id,
                "status": "cancelled",
            })
            .to_string())
        }
        "running" => Err(format!(
            "task {id} is running; it cannot be cancelled from here (let it finish or stop the host)"
        )),
        other => {
            drop(_lock);
            Ok(json!({
                "ok": true,
                "cancelled": false,
                "alreadyGone": true,
                "id": id,
                "status": other,
            })
            .to_string())
        }
    }
}

