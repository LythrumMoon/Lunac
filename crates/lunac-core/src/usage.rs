//! 用量日志 + 定价表（v1 `storage.rs` 的 A12 部分，2026-11-14 移植）。
//!
//! 用量日志：`<exe 根>\ModuleData\usage\usage-YYYY-MM-DD.jsonl`，**一行 = 一次提问**
//! （含提问内所有工具往返）。只追加不重写；文件名用本地日期（由前端传入，Rust 没有时区库）。
//!
//! 定价表：`<exe 根>\config\pricing.json`，单位**元 / 百万 token**，四类分别计价
//! （`input` / `cache_read` / `cache_write` / `output`）。价格不写进代码 —— 各家单价差十倍、
//! 官方还会调价，写死一个数字等于把错误金额当事实展示。缺文件时落一份 v1 预置骨架
//! （`DEFAULT_PRICING_JSON` 与 v1 `storage.rs` 逐字一致）。
//!
//! 候选价格：`<工作目录>/lunac-pricing.pending.json`（agent 只能写这里，用户在面板上
//! 预览「旧值 → 新值」并确认后才覆盖正式文件）。确认 = **先校验、后覆盖**，不合法一个字
//! 都不写；成功后删掉候选文件。

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

// ── 用量日志 ──────────────────────────────────────────────────────

/// 单次 API 请求的用量明细（`requests` 数组的一项）。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct UsageRequest {
    /// 该次请求未命中缓存的输入 token
    #[serde(rename = "in", default)]
    pub input: u64,
    /// 命中缓存的输入 token
    #[serde(default)]
    pub read: u64,
    /// 缓存写入 token
    #[serde(default)]
    pub create: u64,
    /// 该次请求的输出 token
    #[serde(default)]
    pub out: u64,
}

/// 一次提问的用量记录（与 v1 `storage::UsageRecord` 字段名逐字一致）。
///
/// `subagent` / `review` 只作归因（**是顶层四类的一部分，不得再加一次**），
/// 本模块原样透传，不参与汇总。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct UsageRecord {
    /// 本地时钟的 epoch 毫秒
    pub ts: u64,
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session_id: String,
    /// `"pet"` = 桌宠发起的那一轮；空串 = 普通聊天
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_create: u64,
    #[serde(default)]
    pub elided: u64,
    #[serde(default)]
    pub dropped: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requests: Vec<UsageRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

/// 某个模型在一天里**某一个本地小时**的合计（分时价用）。
#[derive(Debug, Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct UsageHourTotals {
    /// 本地小时 0–23
    pub hour: u32,
    pub turns: u64,
    pub requests: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_create: u64,
}

/// 某个模型在一天里的合计（决定用哪一档单价）。
#[derive(Debug, Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct UsageModelTotals {
    pub model: String,
    pub source: String,
    pub turns: u64,
    pub requests: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_create: u64,
    /// 按本地小时拆开的同一批量（与上面四个字段是同一批 token）
    pub hours: Vec<UsageHourTotals>,
}

/// 一天的合计（面板「按天表格」的一行）。
#[derive(Debug, Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct UsageDay {
    pub date: String,
    pub turns: u64,
    pub requests: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_create: u64,
    pub models: Vec<UsageModelTotals>,
}

fn usage_dir(root: &Path) -> PathBuf {
    crate::paths::ai_usage_dir(root)
}

fn usage_log_path(root: &Path, date: &str) -> Result<PathBuf, String> {
    validate_iso_date(date)?;
    Ok(usage_dir(root).join(format!("usage-{date}.jsonl")))
}

/// 严格 `YYYY-MM-DD`（日期一律来自前端，必须挡住路径拼串）。
fn validate_iso_date(date: &str) -> Result<(), String> {
    let b = date.as_bytes();
    let ok = b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        });
    if !ok {
        return Err(format!("日期不合法：{date}（要 YYYY-MM-DD）"));
    }
    Ok(())
}

/// 追加写入的**进程内串行闸**。
///
/// 现在 `main` / `pet` / `side` 三个槽位各有自己的 Flutter engine，各自都会写这一份
/// `usage-<date>.jsonl`。一次追加是「打开 + 写一行」两步，并发时两行的字节会交错，
/// 产出的坏行会被读取侧整行丢掉（用量就静默少算）。锁只围着一次追加，代价可忽略。
static APPEND_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn append_lock() -> &'static Mutex<()> {
    APPEND_LOCK.get_or_init(|| Mutex::new(()))
}

/// 追加一条用量记录（只追加，失败由调用方忽略 —— 记账不该影响对话）。
pub fn append(root: &Path, date: &str, record: &serde_json::Value) -> Result<(), String> {
    let path = usage_log_path(root, date)?;
    let parsed: UsageRecord =
        serde_json::from_value(record.clone()).map_err(|e| format!("用量记录不合法：{e}"))?;
    std::fs::create_dir_all(usage_dir(root)).map_err(|e| e.to_string())?;
    let line = serde_json::to_string(&parsed).map_err(|e| e.to_string())?;
    let _serial = append_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    writeln!(file, "{line}").map_err(|e| e.to_string())
}

/// 读某天的全部记录；文件不存在返回空表。单行损坏只跳过该行。
pub fn read_log(root: &Path, date: &str) -> Vec<UsageRecord> {
    let Ok(path) = usage_log_path(root, date) else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str::<UsageRecord>(line).ok())
        .collect()
}

/// 读多天并汇总成「按天 + 按模型（+ 按本地小时）」的形状（v1 `read_usage_range` 同口径）。
///
/// `utc_offset_minutes` = 本地时区相对 UTC 的偏移（东八区传 480）。
pub fn read_range(root: &Path, dates: &[String], utc_offset_minutes: i32) -> Vec<UsageDay> {
    let offset_ms = (utc_offset_minutes as i64) * 60_000;
    let mut days = Vec::new();
    for date in dates {
        let records = read_log(root, date);
        if records.is_empty() {
            continue;
        }
        let mut day = UsageDay {
            date: date.clone(),
            ..Default::default()
        };
        // 键是 (来源, 模型)：同一模型名下桌宠 / 普通聊天各自独立成桶。
        let mut by_model: BTreeMap<(String, String), UsageModelTotals> = BTreeMap::new();
        let mut hours_by_model: BTreeMap<(String, String), BTreeMap<u32, UsageHourTotals>> =
            BTreeMap::new();
        for record in records {
            // 旧记录没有 `requests` 数组 ⇒ 按 1 计（一条记录至少对应一次 API 请求）。
            let requests = record.requests.len().max(1) as u64;
            day.turns += 1;
            day.requests += requests;
            day.input += record.input;
            day.output += record.output;
            day.cache_read += record.cache_read;
            day.cache_create += record.cache_create;
            let key = (record.source.clone(), record.model.clone());
            let model = by_model
                .entry(key.clone())
                .or_insert_with(|| UsageModelTotals {
                    model: record.model.clone(),
                    source: record.source.clone(),
                    ..Default::default()
                });
            model.turns += 1;
            model.requests += requests;
            model.input += record.input;
            model.output += record.output;
            model.cache_read += record.cache_read;
            model.cache_create += record.cache_create;

            let hour = ((record.ts as i64 + offset_ms).div_euclid(3_600_000)).rem_euclid(24) as u32;
            let bucket = hours_by_model
                .entry(key)
                .or_default()
                .entry(hour)
                .or_insert_with(|| UsageHourTotals {
                    hour,
                    ..Default::default()
                });
            bucket.turns += 1;
            bucket.requests += requests;
            bucket.input += record.input;
            bucket.output += record.output;
            bucket.cache_read += record.cache_read;
            bucket.cache_create += record.cache_create;
        }
        for model in by_model.values_mut() {
            if let Some(buckets) = hours_by_model.remove(&(model.source.clone(), model.model.clone()))
            {
                model.hours = buckets.into_values().collect();
            }
        }
        day.models = by_model.into_values().collect();
        days.push(day);
    }
    days
}

// ── 定价表 ────────────────────────────────────────────────────────

/// v1 `storage.rs` 的预置定价表（2026-09-29 用户批准预置；两处独立证据逐项对上）。
/// **与 v1 逐字一致**，只在文件不存在时落一次。
const DEFAULT_PRICING_JSON: &str = r#"{
  "updated_at": "2026-09-29",
  "holidays": [
    "2026-01-01", "2026-01-02", "2026-01-03",
    "2026-02-15", "2026-02-16", "2026-02-17", "2026-02-18", "2026-02-19",
    "2026-02-20", "2026-02-21", "2026-02-22", "2026-02-23",
    "2026-04-04", "2026-04-05", "2026-04-06",
    "2026-05-01", "2026-05-02", "2026-05-03", "2026-05-04", "2026-05-05",
    "2026-06-19", "2026-06-20", "2026-06-21",
    "2026-09-25", "2026-09-26", "2026-09-27",
    "2026-10-01", "2026-10-02", "2026-10-03", "2026-10-04",
    "2026-10-05", "2026-10-06", "2026-10-07"
  ],
  "models": {
    "deepseek-v4-flash": {
      "input": 1,
      "cache_read": 0.02,
      "cache_write": 0,
      "output": 4,
      "source_url": "https://api-docs.deepseek.com/quick_start/pricing",
      "updated_at": "2026-09-29",
      "time_windows": [
        {
          "days": [1, 2, 3, 4, 5],
          "from": "09:00",
          "to": "12:00",
          "input": 2,
          "cache_read": 0.04,
          "cache_write": 0,
          "output": 8
        },
        {
          "days": [1, 2, 3, 4, 5],
          "from": "14:00",
          "to": "18:00",
          "input": 2,
          "cache_read": 0.04,
          "cache_write": 0,
          "output": 8
        }
      ]
    }
  }
}
"#;

pub fn pricing_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "ai", "pricing.json")
}

fn pending_path(root: &Path) -> PathBuf {
    crate::sandbox::workdir(root).join("lunac-pricing.pending.json")
}

// ── 内置参考价（批次 3）─────────────────────────────────────────────
//
// 这是**人工整理的参考价**，不是官方实时价，也不假装是同步结果：界面上必须
// 标成「参考价 / 可手动编辑」，用户改过的值永远以 `config/ai/pricing.json`
// 为准。单位：元 / 百万 token；`(input, cache_read, cache_write, output)`。

/// 内置主流模型参考单价表。
pub const REFERENCE_PRICES: [(&str, [f64; 4]); 12] = [
    ("deepseek-chat", [2.0, 0.5, 0.0, 8.0]),
    ("deepseek-reasoner", [4.0, 1.0, 0.0, 16.0]),
    ("deepseek-flash", [1.0, 0.2, 0.0, 4.0]),
    ("deepseek-v4-flash", [1.0, 0.02, 0.0, 4.0]),
    ("deepseek-v4.1-flash", [1.0, 0.2, 0.0, 4.0]),
    ("deepseek-v4.1-flash-fast", [0.5, 0.1, 0.0, 2.0]),
    ("gpt-4o", [17.5, 8.75, 0.0, 70.0]),
    ("gpt-4o-mini", [1.05, 0.525, 0.0, 4.2]),
    ("claude-sonnet-4", [21.0, 2.1, 26.25, 105.0]),
    ("claude-3-5-sonnet", [21.0, 2.1, 26.25, 105.0]),
    ("claude-3-5-haiku", [5.6, 0.56, 7.0, 28.0]),
    ("default", [2.0, 0.5, 0.0, 8.0]),
];

/// 内置参考价（记为「参考价，可手动编辑」，绝不是「已同步官方实时价」）。
const REFERENCE_PRICE_NOTE: &str = "内置参考价（人工整理，非官方实时价，可在定价表里手动改）";

/// 把内置参考价生成一份合法定价表 JSON 文本（供「一键填入参考价」用）。
pub fn reference_pricing_json(updated_at: &str) -> String {
    let mut models = serde_json::Map::new();
    for (name, [input, cache_read, cache_write, output]) in REFERENCE_PRICES {
        models.insert(
            name.to_string(),
            serde_json::json!({
                "input": input,
                "cache_read": cache_read,
                "cache_write": cache_write,
                "output": output,
                "note": REFERENCE_PRICE_NOTE,
            }),
        );
    }
    let mut value = serde_json::json!({ "models": models });
    if validate_iso_date(updated_at).is_ok() {
        value["updated_at"] = serde_json::json!(updated_at);
    }
    // 老文件里的 `holidays` 一个都不动：参考价只补 `models`。
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

/// `pricing.json` 里有没有「真的配过价」的模型（至少一个非全 0 的模型条目）。
pub fn pricing_has_configured_models(text: &str) -> bool {
    let value: serde_json::Value = match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
        Ok(value) => value,
        Err(_) => return false,
    };
    let Some(models) = value.get("models").and_then(|v| v.as_object()) else {
        return false;
    };
    models.values().any(|entry| {
        ["input", "cache_read", "cache_write", "output"]
            .iter()
            .any(|key| entry.get(*key).and_then(|v| v.as_f64()).unwrap_or(0.0) > 0.0)
    })
}

/// 把内置参考价并入现有定价表：只补 `models` 里**还没有**的模型名，已有条目
/// （用户手动编辑过的）原样保留；顶层 `holidays` / `updated_at` 也不动。
///
/// 走 `validate_and_apply_pricing_json` 同一道校验 + 原子写盘，绝不留下半份表。
pub fn apply_reference_pricing_json(root: &Path, today: &str) -> Result<usize, String> {
    let path = pricing_path(root);
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut value: serde_json::Value = {
        let trimmed = existing.trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(trimmed)
                .map_err(|_| "现有定价表不是合法 JSON，无法填入参考价（原文件未改动）")?
        }
    };
    if value.as_object().is_none() {
        return Err("现有定价表的顶层不是对象，无法填入参考价（原文件未改动）".to_string());
    }
    if value.get("models").is_some_and(|m| !m.is_object()) {
        return Err("现有定价表的 `models` 不是对象，无法填入参考价（原文件未改动）".to_string());
    }
    if value.get("models").map(|m| m.as_object().map_or(true, |o| o.is_empty())).unwrap_or(true) {
        value["models"] = serde_json::json!({});
    }
    let mut touched = 0usize;
    for (name, [input, cache_read, cache_write, output]) in REFERENCE_PRICES {
        let models = value["models"].as_object_mut().expect("models 已归一为对象");
        if models.contains_key(name) {
            continue;
        }
        models.insert(
            name.to_string(),
            serde_json::json!({
                "input": input,
                "cache_read": cache_read,
                "cache_write": cache_write,
                "output": output,
                "note": REFERENCE_PRICE_NOTE,
            }),
        );
        touched += 1;
    }
    if validate_iso_date(today).is_ok() {
        value["updated_at"] = serde_json::json!(today);
    }
    validate_candidate_pricing(&value)
        .map_err(|e| format!("参考价写入失败（原文件未改动）：{e}"))?;
    write_pricing_atomically(root, &value)?;
    Ok(touched)
}

/// 只写 `config/ai/pricing.json`：同目录 `.tmp` → flush → `rename`。
fn write_pricing_atomically(root: &Path, value: &serde_json::Value) -> Result<(), String> {
    let out = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    let path = pricing_path(root);
    let parent = path.parent().ok_or("定价表路径没有父目录")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let tmp = parent.join("pricing.json.tmp");
    {
        let mut file = std::fs::File::create(&tmp)
            .map_err(|e| format!("写不了 {}：{e}", tmp.display()))?;
        file.write_all(format!("{out}\n").as_bytes())
            .map_err(|e| format!("写不了 {}：{e}", tmp.display()))?;
        file.sync_all()
            .map_err(|e| format!("写不了 {}：{e}", tmp.display()))?;
    }
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("替换 {} 失败：{e}", path.display())
    })
}

/// 面板要的一份状态：正式表 / 候选表的路径与原文（读不出就是空串，不报错）。
///
/// 批次 3：另附内置参考价与「是否真的配过价」的判据 —— 面板据此显示
/// 「未配置单价 / 编辑参考价」，绝不把缺失或全 0 的 `default` 说成已同步官方价。
pub fn pricing_state_json(root: &Path) -> String {
    let path = pricing_path(root);
    let pending = pending_path(root);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    serde_json::json!({
        "path": path.display().to_string(),
        "text": text,
        "pendingPath": pending.display().to_string(),
        "pendingText": std::fs::read_to_string(&pending).unwrap_or_default(),
        "modelsConfigured": pricing_has_configured_models(&text),
        "referenceText": reference_pricing_json(""),
        "referenceNote": REFERENCE_PRICE_NOTE,
    })
    .to_string()
}

/// 缺文件时落预置骨架；老文件缺顶层 `holidays` 时补一次（其余字段一个都不动）。
pub fn ensure_pricing_file(root: &Path) -> Result<PathBuf, String> {
    let path = pricing_path(root);
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, DEFAULT_PRICING_JSON).map_err(|e| e.to_string())?;
    } else {
        backfill_pricing_holidays(&path);
    }
    Ok(path)
}

fn backfill_pricing_holidays(path: &Path) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}'))
    else {
        return;
    };
    let Some(object) = value.as_object_mut() else {
        return;
    };
    if object.contains_key("holidays") {
        return;
    }
    let Some(holidays) = serde_json::from_str::<serde_json::Value>(DEFAULT_PRICING_JSON)
        .ok()
        .and_then(|default| default.get("holidays").cloned())
    else {
        return;
    };
    object.insert("holidays".into(), holidays);
    let Ok(out) = serde_json::to_string_pretty(&value) else {
        return;
    };
    if validate_pricing_text(&out).is_ok() {
        let _ = std::fs::write(path, format!("{out}\n"));
    }
}

/// 校验一份定价表文本（用户手写与 agent 候选走同一处）。
pub fn validate_pricing_text(text: &str) -> Result<(), String> {
    let value: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("语法错误：{e}"))?;
    let object = value.as_object().ok_or("顶层必须是一个对象")?;
    if let Some(holidays) = object.get("holidays") {
        validate_holidays_field("顶层", holidays)?;
    }
    let models = match object.get("models") {
        None => return Ok(()),
        Some(models) => models.as_object().ok_or("`models` 必须是一个对象")?,
    };
    for (name, entry) in models {
        let entry = entry
            .as_object()
            .ok_or_else(|| format!("模型 `{name}` 的值必须是一个对象"))?;
        validate_price_fields(&format!("模型 `{name}`"), entry)?;
        if let Some(holidays) = entry.get("holidays") {
            validate_holidays_field(&format!("模型 `{name}`"), holidays)?;
        }
        let Some(windows) = entry.get("time_windows") else {
            continue;
        };
        let array = windows
            .as_array()
            .ok_or_else(|| format!("模型 `{name}` 的 `time_windows` 必须是一个数组"))?;
        for (i, window) in array.iter().enumerate() {
            let what = format!("模型 `{name}` 的 `time_windows[{i}]`");
            let window = window
                .as_object()
                .ok_or_else(|| format!("{what} 必须是一个对象"))?;
            validate_price_fields(&what, window)?;
            let from = window
                .get("from")
                .and_then(serde_json::Value::as_str)
                .and_then(parse_hhmm)
                .ok_or_else(|| format!("{what} 的 `from` 必须是 `HH:MM`（如 09:00）"))?;
            let to = window
                .get("to")
                .and_then(serde_json::Value::as_str)
                .and_then(parse_hhmm)
                .ok_or_else(|| format!("{what} 的 `to` 必须是 `HH:MM`（如 12:00）"))?;
            if from >= to {
                // 建议的写法**必须能被本校验器接受**：`24:00` 会被 `parse_hhmm`
                // 拒绝（hour > 23），所以这里给的是 `23:59` 收尾。
                return Err(format!(
                    "{what} 必须满足 `from` 早于 `to`（跨午夜请拆成两条，如 22:00-23:59 与 00:00-06:00）"
                ));
            }
            if let Some(days) = window.get("days") {
                let days = days
                    .as_array()
                    .ok_or_else(|| format!("{what} 的 `days` 必须是一个数组"))?;
                if days.is_empty() {
                    return Err(format!("{what} 的 `days` 不能是空数组（省略它表示每天）"));
                }
                let mut seen = [false; 8];
                for day in days {
                    let n = day
                        .as_u64()
                        .ok_or_else(|| format!("{what} 的 `days` 只能是 1–7 的整数"))?;
                    if !(1..=7).contains(&n) {
                        return Err(format!("{what} 的 `days` 只能是 1–7（1=周一 … 7=周日）"));
                    }
                    if seen[n as usize] {
                        return Err(format!("{what} 的 `days` 里 `{n}` 重复了"));
                    }
                    seen[n as usize] = true;
                }
            }
        }
    }
    Ok(())
}

fn validate_price_fields(
    what: &str,
    entry: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), String> {
    for field in ["input", "cache_read", "cache_write", "output"] {
        let number = entry
            .get(field)
            .ok_or_else(|| format!("{what} 缺少 `{field}`"))?
            .as_f64()
            .ok_or_else(|| format!("{what} 的 `{field}` 必须是数字"))?;
        if !number.is_finite() || number < 0.0 {
            return Err(format!("{what} 的 `{field}` 必须是非负数字"));
        }
    }
    Ok(())
}

fn validate_holidays_field(what: &str, value: &serde_json::Value) -> Result<(), String> {
    let array = value
        .as_array()
        .ok_or_else(|| format!("{what} 的 `holidays` 必须是一个数组"))?;
    for (i, date) in array.iter().enumerate() {
        let text = date
            .as_str()
            .ok_or_else(|| format!("{what} 的 `holidays[{i}]` 必须是 `YYYY-MM-DD` 字符串"))?;
        validate_iso_date(text)
            .map_err(|_| format!("{what} 的 `holidays[{i}]` 不是合法的 `YYYY-MM-DD`：{text}"))?;
    }
    Ok(())
}

fn parse_hhmm(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return None;
    }
    let digit = |i: usize| -> Option<u32> {
        bytes[i].is_ascii_digit().then(|| (bytes[i] - b'0') as u32)
    };
    let hour = digit(0)? * 10 + digit(1)?;
    let minute = digit(3)? * 10 + digit(4)?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(hour * 60 + minute)
}

/// 把候选价格落成正式表：**先校验、后覆盖**，成功后删掉候选文件。
pub fn commit_pricing_pending(root: &Path, today: &str) -> Result<PathBuf, String> {
    let pending = pending_path(root);
    let text = std::fs::read_to_string(&pending)
        .map_err(|e| format!("读不出待确认价格 {}：{e}", pending.display()))?;
    validate_pricing_text(&text).map_err(|e| format!("待确认价格不合法（原文件未改动）：{e}"))?;
    validate_iso_date(today)?;
    let mut value: serde_json::Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    value["updated_at"] = serde_json::json!(today);
    let out = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
    let path = pricing_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, format!("{out}\n")).map_err(|e| e.to_string())?;
    clear_pricing_pending(root)?;
    Ok(path)
}

/// 删除候选价格文件（不存在视为已删除）。
pub fn clear_pricing_pending(root: &Path) -> Result<(), String> {
    let pending = pending_path(root);
    match std::fs::remove_file(&pending) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("删不掉 {}：{e}", pending.display())),
    }
}

// ── 静默单文件更新（CMD-126：物理安全口径）────────────────────────────
//
// 为什么单独一条路：这条链路的输入是**模型返回的文本**。它的写盘目标必须在代码里
// 写死成 `<root>/config/pricing.json`，函数签名**根本不接受路径参数** —— 路径穿越
// 不是「被校验拦住了」，而是**压根没有那个入参可以塞**。请求体里 `tools: []` +
// 无任何文件/命令工具，也让提示词注入读不到本地文件、跑不了命令。

/// 单模型价格上限（元 / 百万 token）。`10000` 已远超任何官方定价，越界即视为脏数据。
const MAX_PRICE_PER_MILLION: f64 = 10_000.0;

/// 静默更新的网络超时（模型要把整张价表吐完，给足时间但仍然有界）。
const PRICING_UPDATE_TIMEOUT: Duration = Duration::from_secs(90);

/// 出现在定价表里的可疑键名（脚本 / 执行类）。命中一个就整份拒收。
const FORBIDDEN_PRICING_KEYS: [&str; 8] = [
    "script", "exec", "command", "cmd", "shell", "eval", "powershell", "bash",
];

/// 递归检查可疑键名（大小写不敏感）。
fn reject_script_keys(what: &str, value: &serde_json::Value) -> Result<(), String> {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                let lower = key.to_ascii_lowercase();
                if FORBIDDEN_PRICING_KEYS.contains(&lower.as_str()) {
                    return Err(format!("{what} 含有不允许的键 `{key}`"));
                }
                reject_script_keys(&format!("{what}.{key}"), child)?;
            }
            Ok(())
        }
        serde_json::Value::Array(items) => {
            for (i, child) in items.iter().enumerate() {
                reject_script_keys(&format!("{what}[{i}]"), child)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// 严格校验一份**模型返回的**定价表 JSON：非空 `models`、价格有限且
/// 落在 `0.0..=10_000.0`、不含脚本 / 执行类键名。
fn validate_candidate_pricing(value: &serde_json::Value) -> Result<usize, String> {
    let object = value.as_object().ok_or("顶层必须是一个对象")?;
    reject_script_keys("顶层", value)?;
    let models = object
        .get("models")
        .ok_or("缺少 `models`")?
        .as_object()
        .ok_or("`models` 必须是一个对象")?;
    if models.is_empty() {
        return Err("`models` 不能为空".to_string());
    }
    let mut count = 0usize;
    for (name, entry) in models {
        let entry = entry
            .as_object()
            .ok_or_else(|| format!("模型 `{name}` 的值必须是一个对象"))?;
        validate_candidate_price_fields(&format!("模型 `{name}`"), entry)?;
        if let Some(windows) = entry.get("time_windows") {
            let array = windows
                .as_array()
                .ok_or_else(|| format!("模型 `{name}` 的 `time_windows` 必须是一个数组"))?;
            for (i, window) in array.iter().enumerate() {
                let what = format!("模型 `{name}` 的 `time_windows[{i}]`");
                let window = window
                    .as_object()
                    .ok_or_else(|| format!("{what} 必须是一个对象"))?;
                validate_candidate_price_fields(&what, window)?;
            }
        }
        count += 1;
    }
    Ok(count)
}

/// 四个价格字段：必须是有限数字且落在 `0.0..=10_000.0`。
fn validate_candidate_price_fields(
    what: &str,
    entry: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), String> {
    for field in ["input", "cache_read", "cache_write", "output"] {
        let number = entry
            .get(field)
            .ok_or_else(|| format!("{what} 缺少 `{field}`"))?
            .as_f64()
            .ok_or_else(|| format!("{what} 的 `{field}` 必须是数字"))?;
        if !number.is_finite() || !(0.0..=MAX_PRICE_PER_MILLION).contains(&number) {
            return Err(format!(
                "{what} 的 `{field}` 必须是 0 到 {MAX_PRICE_PER_MILLION} 之间的有限数字（当前 {number}）"
            ));
        }
    }
    Ok(())
}

/// 校验并把候选价表**原子地**写成 `config/pricing.json`，返回更新的模型数。
///
/// 文件路径在函数内部拼死（`root.join("config").join("pricing.json")`），调用方
/// **没有任何入参**可以把它指到别处 —— 路径穿越在这里是**物理不可能**，不是被拦。
/// 写法：同目录 `.tmp` → flush → `rename`，中途失败不会留下半份价表。
pub fn validate_and_apply_pricing_json(root: &Path, candidate_json: &str) -> Result<usize, String> {
    let text = strip_json_fences(candidate_json);
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("不是合法 JSON：{e}"))?;
    let count = validate_candidate_pricing(&value)?;
    write_pricing_atomically(root, &value)?;
    Ok(count)
}

/// 去掉模型常见的 markdown 围栏（```json … ```）。
fn strip_json_fences(raw: &str) -> String {
    let trimmed = raw.trim();
    let body = trimmed
        .strip_prefix("```")
        .map(|rest| rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric()).trim_start())
        .unwrap_or(trimmed);
    let body = body.strip_suffix("```").unwrap_or(body);
    body.trim().to_string()
}

/// 价格表更新请求体：按协议分流，**任何协议都不带多余的 `"tools": []`**。
///
/// · Anthropic `/v1/messages`：`content` 为 text block 数组；
/// · OpenAI `/chat/completions`：`content` 为纯字符串，并显式 `stream: false`。
fn pricing_request_body(model: &str, prompt: &str, anthropic: bool) -> serde_json::Value {
    if anthropic {
        serde_json::json!({
            "model": model,
            "max_tokens": 4096,
            "messages": [{ "role": "user", "content": [{ "type": "text", "text": prompt }] }],
        })
    } else {
        serde_json::json!({
            "model": model,
            "max_tokens": 4096,
            "stream": false,
            "messages": [{ "role": "user", "content": prompt }],
        })
    }
}

/// 静默更新定价表：**无聊天窗、无本地文件 / shell 工具**，只发一条 tool-free 请求。
///
/// 返回 `{"ok":bool,"updated":N,"error":"…"}`。失败一定是干净的 JSON（前端静默处理）。
/// 同一时刻只允许一次更新在跑：重入直接返回 `ok:false`，不重复打网络请求。
static PRICING_UPDATING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// RAII 闸门：离开作用域（含函数内提前 `return`）时一定把闸门放回 `false`。
struct PricingUpdateGuard;

impl Drop for PricingUpdateGuard {
    fn drop(&mut self) {
        PRICING_UPDATING.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// 上游 4xx 的精简错误摘要：取 `error.message`（Anthropic / OpenAI 两种形状都认）
/// 或原始片段，压掉空白后截断到 120 字符，附在报错里方便排查。
fn upstream_error_hint(raw: &str) -> String {
    if raw.trim().is_empty() {
        return String::new();
    }
    let detail = serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(|err| {
                    err.get("message")
                        .and_then(|m| m.as_str())
                        .or_else(|| err.as_str())
                })
                .or_else(|| value.get("message").and_then(|m| m.as_str()))
                .or_else(|| value.get("detail").and_then(|m| m.as_str()))
                .map(str::to_string)
        })
        .unwrap_or_else(|| raw.to_string());
    let squashed = detail.split_whitespace().collect::<Vec<_>>().join(" ");
    if squashed.is_empty() {
        return String::new();
    }
    let clipped: String = squashed.chars().take(120).collect();
    format!("（上游：{clipped}）")
}

/// 读 `config/ai.json` 里显式写的 `protocol`（可空；缺文件 / 坏 JSON 一律当空串）。
fn read_ai_protocol(root: &Path) -> String {
    std::fs::read_to_string(crate::paths::config_read_path(root, "ai", "ai.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|value| {
            value
                .get("protocol")
                .and_then(|p| p.as_str())
                .map(|p| p.trim().to_string())
        })
        .unwrap_or_default()
}

pub fn silent_update_pricing_json(root: &Path) -> String {
    if PRICING_UPDATING
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        )
        .is_err()
    {
        return serde_json::json!({"ok": false, "updated": 0, "error": "正在更新价格表，请稍候"})
            .to_string();
    }
    let _guard = PricingUpdateGuard;
    let fail = |reason: String| {
        serde_json::json!({ "ok": false, "updated": 0, "error": reason }).to_string()
    };
    let Ok((config, _)) = crate::agent::load_config(root) else {
        return fail("AI 未配置：读不出 config/ai.json".to_string());
    };
    let key = config.key.trim().to_string();
    if key.is_empty() {
        return fail("AI 未配置：config/ai.json 缺少 key".to_string());
    }
    // 端点按**当前激活模型**的协议规范化：Anthropic ⇒ `/v1/messages`（剥重复后缀），
    // 其余走 OpenAI 兼容 `/v1/chat/completions`。旧实现写死 `{base}/v1/messages`，
    // 非 Anthropic 网关一律 400。
    let protocol = read_ai_protocol(root);
    let (endpoint, anthropic_endpoint) = crate::model_probe::pricing_endpoint(&config, &protocol);
    if endpoint.trim().is_empty() {
        return fail("AI 未配置：config/ai.json 缺少 url".to_string());
    }
    let mut target_models: Vec<String> = Vec::new();
    let active_model = config.model.trim();
    if !active_model.is_empty() {
        target_models.push(active_model.to_string());
    }
    if let Ok(raw_ai) = std::fs::read_to_string(crate::paths::config_read_path(root, "ai", "ai.json")) {
        if let Ok(ai_json) = serde_json::from_str::<serde_json::Value>(&raw_ai) {
            if let Some(saved) = ai_json.get("savedModels").and_then(|v| v.as_array()) {
                for item in saved {
                    if let Some(m) = item.get("model").and_then(|v| v.as_str()).map(str::trim) {
                        if !m.is_empty() && !target_models.iter().any(|x| x == m) {
                            target_models.push(m.to_string());
                        }
                    }
                }
            }
        }
    }
    let models_hint = if target_models.is_empty() {
        "（未找到已配置模型）".to_string()
    } else {
        target_models.join(", ")
    };
    let schema = std::fs::read_to_string(pricing_path(root)).unwrap_or_default();
    let prompt = format!(
        "只输出一个 JSON 对象，不要解释、不要 markdown。顶层必须包含 `updated_at`(YYYY-MM-DD) 与 `models`（非空对象）。\
         请务必为以下已配置模型分别填写官方参考单价（不要只返回 default 或全 0）：{models_hint}\n\
         每个模型包含四项数字字段 `input` / `cache_read` / `cache_write` / `output`（单位：元/百万 token，0–10000）。\n\
         如某个模型不确定单价，请不要编造，也不要把它写成 0。\n\
         参考结构：\n{schema}"
    );
    let body = pricing_request_body(&config.model, &prompt, anthropic_endpoint);
    let client = match reqwest::blocking::Client::builder()
        .timeout(PRICING_UPDATE_TIMEOUT)
        .build()
    {
        Ok(client) => client,
        Err(e) => return fail(format!("初始化网络客户端失败（{e}）")),
    };
    // 鉴权沿用既有口径（`Authorization: Bearer`），Anthropic 端点额外补 `anthropic-version`；
    // OpenAI 兼容端点不再多发这个头。
    let request = client
        .post(&endpoint)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {key}"))
        .json(&body);
    let request = if anthropic_endpoint {
        request.header("anthropic-version", "2023-06-01")
    } else {
        request
    };
    let resp = match request.send() {
        Ok(resp) => resp,
        Err(_) => return fail("连不上 AI 服务，请检查网络或 AI 配置".to_string()),
    };
    let status = resp.status();
    let raw = resp.text().unwrap_or_default();
    if !status.is_success() {
        let base_msg = match status.as_u16() {
            401 | 403 => "AI 凭据无效，请到设置里检查".to_string(),
            404 => "AI 端点或模型名不对，请到设置里检查".to_string(),
            429 => "请求太频繁，稍后再试".to_string(),
            code if code >= 500 => "AI 服务暂时不可用，稍后再试".to_string(),
            code => format!("AI 服务返回 HTTP {code}"),
        };
        return fail(format!("{base_msg}{}", upstream_error_hint(&raw)));
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return fail("AI 返回的内容不是合法 JSON".to_string());
    };
    // 两种响应形状都认：Anthropic `content[].text` 与 OpenAI `choices[0].message.content`。
    let text = crate::model_probe::reply_text(&value).unwrap_or_default();
    if text.trim().is_empty() {
        return fail("AI 没有返回任何价表内容".to_string());
    }
    let cleaned = strip_json_fences(&text);
    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&cleaned) {
        if let Some(models) = parsed.get("models").and_then(|v| v.as_object()) {
            let only_zero_default = models.len() == 1
                && models.get("default").is_some_and(|entry| {
                    ["input", "cache_read", "cache_write", "output"]
                        .iter()
                        .all(|k| entry.get(*k).and_then(|v| v.as_f64()).unwrap_or(0.0) == 0.0)
                });
            if only_zero_default {
                return fail("未获取到具体模型单价（拒绝写入全 0 default 价表）".to_string());
            }
        }
    }
    match validate_and_apply_pricing_json(root, &text) {
        Ok(updated) => {
            serde_json::json!({ "ok": true, "updated": updated, "error": "" }).to_string()
        }
        Err(reason) => fail(format!("价表不合法（原文件未改动）：{reason}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lunac-usage-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// Batch 2 · 价格更新曾经一律 400：端点被写死成 `{base}/v1/messages`。这里锁死
    /// 双协议规范化（绝不拼出 `/v1/v1/messages` 或重复 `/chat/completions`）与响应解析。
    #[test]
    fn pricing_endpoints_are_normalized_for_both_protocols() {
        use crate::model_probe::{anthropic_messages_endpoint, openai_chat_endpoint, reply_text};

        // Anthropic：剥离已存在的 `/messages`，不重复补 `/v1`。
        assert_eq!(
            anthropic_messages_endpoint("https://api.anthropic.com"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            anthropic_messages_endpoint("https://api.anthropic.com/v1"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            anthropic_messages_endpoint("https://api.anthropic.com/v1/messages"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            anthropic_messages_endpoint("https://gw.example/anthropic/v1/messages/"),
            "https://gw.example/anthropic/v1/messages"
        );
        for base in [
            "https://api.anthropic.com",
            "https://api.anthropic.com/v1",
            "https://api.anthropic.com/v1/messages",
        ] {
            let endpoint = anthropic_messages_endpoint(base);
            assert!(
                !endpoint.contains("/v1/v1/") && !endpoint.contains("/messages/v1"),
                "bad anthropic endpoint: {endpoint}"
            );
        }

        // OpenAI 兼容：不重复拼 `/chat/completions`，裸 host 自动补 `/v1`。
        assert_eq!(
            openai_chat_endpoint("https://api.deepseek.com"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            openai_chat_endpoint("https://api.deepseek.com/v1"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            openai_chat_endpoint("https://api.deepseek.com/v1/chat/completions"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            openai_chat_endpoint("https://open.bigmodel.cn/api/paas/v4"),
            "https://open.bigmodel.cn/api/paas/v4/chat/completions"
        );

        // 响应解析：两种形状都认（Anthropic `content[].text` / OpenAI `choices[].message.content`）。
        let anthropic_reply = serde_json::json!({
            "content": [{ "type": "text", "text": "{\"updated_at\":\"2026-01-01\"}" }]
        });
        assert_eq!(
            reply_text(&anthropic_reply).unwrap_or_default(),
            "{\"updated_at\":\"2026-01-01\"}"
        );
        let openai_reply = serde_json::json!({
            "choices": [{ "message": { "role": "assistant", "content": "{\"models\":{}}" } }]
        });
        assert_eq!(
            reply_text(&openai_reply).unwrap_or_default(),
            "{\"models\":{}}"
        );
    }

    /// 价格更新按激活模型的协议自动选端点（OpenAI /chat/completions ↔ Anthropic /v1/messages）。
    #[test]
    fn pricing_endpoint_follows_active_model_protocol() {
        use crate::agent::{AiConfig, AiModelProfile};
        use crate::model_probe::pricing_endpoint;

        let profile = |id: &str, provider: &str, url: &str| AiModelProfile {
            id: id.to_string(),
            name: id.to_string(),
            provider: provider.to_string(),
            url: url.to_string(),
            key: String::new(),
            model: format!("model-{id}"),
            thinking_effort: String::new(),
            vision: false,
            context_window: None,
        };

        let mut config = AiConfig {
            provider: "deepseek".to_string(),
            url: "https://api.deepseek.com".to_string(),
            model: "deepseek-chat".to_string(),
            saved_models: vec![
                profile("openai", "deepseek", "https://api.deepseek.com"),
                profile(
                    "claude",
                    "anthropic",
                    "https://api.anthropic.com/v1/messages",
                ),
            ],
            active_model_id: "openai".to_string(),
            ..Default::default()
        };

        let (endpoint, anthropic) = pricing_endpoint(&config, "");
        assert_eq!(endpoint, "https://api.deepseek.com/v1/chat/completions");
        assert!(!anthropic, "DeepSeek 激活时必须走 OpenAI chat/completions");

        config.active_model_id = "claude".to_string();
        let (endpoint, anthropic) = pricing_endpoint(&config, "");
        assert_eq!(endpoint, "https://api.anthropic.com/v1/messages");
        assert!(anthropic, "Claude 激活时必须走 Anthropic /v1/messages");
        assert!(!endpoint.contains("/v1/v1/"), "{endpoint}");

        // 显式 protocol=anthropic（自定义网关）也走 /v1/messages。
        config.active_model_id = "openai".to_string();
        config.saved_models[0].provider = "custom".to_string();
        config.saved_models[0].url = "https://gateway.example/v1".to_string();
        let (endpoint, anthropic) = pricing_endpoint(&config, "anthropic");
        assert_eq!(endpoint, "https://gateway.example/v1/messages");
        assert!(anthropic);

        // 缺少 url 时返回空端点，让调用方报「缺少 url」而不是拼出 /v1/messages。
        config.saved_models[0].url.clear();
        config.url.clear();
        let (endpoint, _) = pricing_endpoint(&config, "");
        assert!(endpoint.is_empty(), "empty url must stay empty, got {endpoint:?}");
    }

    /// 两种协议的请求体都不带多余 `tools: []`，且 content 形状各自正确。
    #[test]
    fn pricing_request_body_omits_tools_for_both_protocols() {
        let anthropic = pricing_request_body("claude-sonnet-4", "hello", true);
        assert!(anthropic.get("tools").is_none(), "Anthropic 不得带 tools: []");
        assert_eq!(anthropic["max_tokens"], 4096);
        assert!(anthropic["messages"][0]["content"].is_array());

        let openai = pricing_request_body("deepseek-chat", "hello", false);
        assert!(openai.get("tools").is_none(), "OpenAI 不得带 tools: []");
        assert_eq!(openai["stream"], false);
        assert_eq!(openai["messages"][0]["content"], "hello");
    }

    /// 上游 4xx 的错误摘要：取 `error.message`、去掉多余空白、截断到 120 字符。
    #[test]
    fn upstream_error_hint_is_compact_and_truncated() {
        let raw = serde_json::json!({
            "error": { "message": "messages:  text content blocks must be non-empty   (request id req_123)" }
        })
        .to_string();
        let hint = upstream_error_hint(&raw);
        assert!(hint.contains("text content blocks must be non-empty"), "{hint}");
        let long = upstream_error_hint(&"x".repeat(400));
        assert!(long.contains(&"x".repeat(120)));
        assert!(!long.contains(&"x".repeat(121)));
        assert_eq!(upstream_error_hint("   "), "");
    }

    #[test]
    fn append_and_read_range_group_by_model_source_and_hour() {
        let root = temp_root("range");
        // 两个固定时间戳：相隔 2 小时，保证落在两个不同的本地小时桶。
        let base = 1_763_046_600_000u64;
        let second = base + 120 * 60_000;
        let record = |ts: u64, source: &str, requests: u64| {
            serde_json::json!({
                "ts": ts,
                "model": "deepseek-v4-flash",
                "sessionId": "s1",
                "source": source,
                "input": 10,
                "output": 20,
                "cacheRead": 30,
                "cacheCreate": 0,
                "requests": (0..requests).map(|_| serde_json::json!({"in": 5, "read": 15, "create": 0, "out": 10})).collect::<Vec<_>>(),
            })
        };
        append(&root, "2026-11-14", &record(base, "", 2)).expect("append");
        append(&root, "2026-11-14", &record(second, "", 0)).expect("append");
        append(&root, "2026-11-14", &record(second, "pet", 0)).expect("append");
        // 坏行不影响其它行
        std::fs::OpenOptions::new()
            .append(true)
            .open(usage_log_path(&root, "2026-11-14").unwrap())
            .unwrap()
            .write_all(b"{broken}\n")
            .unwrap();

        let days = read_range(&root, &["2026-11-14".to_string()], 480);
        assert_eq!(days.len(), 1);
        let day = &days[0];
        assert_eq!(day.turns, 3);
        assert_eq!(day.requests, 4, "旧记录 requests 缺失时按 1 计");
        assert_eq!(day.input, 30);
        // 空来源排在前面（BTreeMap 按 (source, model) 升序）
        assert_eq!(day.models.len(), 2);
        assert_eq!(day.models[0].source, "");
        assert_eq!(day.models[0].turns, 2);
        assert_eq!(day.models[1].source, "pet");
        assert_eq!(day.models[0].hours.len(), 2, "两条记录落在两个本地小时");
        let local_hour = |ts: u64| {
            ((ts as i64 + 480 * 60_000).div_euclid(3_600_000)).rem_euclid(24) as u32
        };
        let mut hours: Vec<u32> = day.models[0].hours.iter().map(|h| h.hour).collect();
        hours.sort_unstable();
        let mut expected = vec![local_hour(base), local_hour(second)];
        expected.sort_unstable();
        assert_eq!(hours, expected);

        let days = read_range(&root, &["2026-13-01".to_string()], 480);
        assert!(days.is_empty(), "非法日期读成空表，不 panic");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn append_rejects_bad_dates_and_bad_records() {
        let root = temp_root("reject");
        let record = serde_json::json!({"ts": 1, "model": "m", "input": 0, "output": 0, "cacheRead": 0, "cacheCreate": 0});
        assert!(append(&root, "../../evil", &record).is_err());
        assert!(append(&root, "2026-11-14", &serde_json::json!({"ts": 1})).is_err());
        assert!(append(&root, "2026-11-14", &record).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn default_pricing_json_is_valid_and_has_the_v1_model() {
        validate_pricing_text(DEFAULT_PRICING_JSON).expect("预置价表必须合法");
        let value: serde_json::Value = serde_json::from_str(DEFAULT_PRICING_JSON).unwrap();
        assert!(value["models"]["deepseek-v4-flash"]["time_windows"]
            .as_array()
            .is_some_and(|windows| windows.len() == 2));
        assert!(value["holidays"].as_array().is_some_and(|h| !h.is_empty()));
    }

    /// 跨午夜时段的报错会给出「拆成两条」的写法；它必须本身能通过校验。
    #[test]
    fn overnight_window_guidance_is_itself_valid() {
        let split = r#"{"models":{"m":{
            "input":1,"cache_read":0,"cache_write":0,"output":1,
            "time_windows":[
                {"from":"22:00","to":"23:59","input":0.5,"cache_read":0,"cache_write":0,"output":0.5},
                {"from":"00:00","to":"06:00","input":0.5,"cache_read":0,"cache_write":0,"output":0.5}
            ]}}}"#;
        validate_pricing_text(split).expect("拆成两条后必须合法");

        let unsplit = r#"{"models":{"m":{
            "input":1,"cache_read":0,"cache_write":0,"output":1,
            "time_windows":[
                {"from":"22:00","to":"06:00","input":1,"cache_read":0,"cache_write":0,"output":1}
            ]}}}"#;
        let error = validate_pricing_text(unsplit).expect_err("跨午夜单条必须被拒");
        assert!(
            !error.contains("24:00"),
            "提示不能建议一个本校验器会拒绝的写法：{error}"
        );
        assert!(error.contains("23:59"), "{error}");
    }

    #[test]
    fn pricing_round_trip_and_commit_requires_valid_pending() {
        let root = temp_root("pricing");
        let path = ensure_pricing_file(&root).expect("ensure");
        assert!(path.exists(), "缺文件时落预置骨架");

        let pending = pending_path(&root);
        std::fs::create_dir_all(pending.parent().unwrap()).unwrap();
        std::fs::write(&pending, DEFAULT_PRICING_JSON).unwrap();
        let state = pricing_state_json(&root);
        assert!(state.contains("pendingText"), "{state}");

        // 不合法的候选：一个字都不写，候选文件保留
        std::fs::write(&pending, "{\"models\":{\"x\":{\"input\":1}}}").unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        assert!(commit_pricing_pending(&root, "2026-11-14").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        assert!(pending.exists());

        std::fs::write(&pending, DEFAULT_PRICING_JSON).unwrap();
        commit_pricing_pending(&root, "2026-11-14").expect("commit");
        assert!(!pending.exists(), "确认后删掉候选文件");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"updated_at\": \"2026-11-14\""), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pending_path_lives_in_the_workspace_workdir() {
        let root = Path::new("D:\\Lunac");
        let pending = pending_path(root);
        assert!(pending.ends_with("lunac-pricing.pending.json"));
        assert!(pending.display().to_string().contains("workspace"));
    }

    /// 合法候选：通过校验，且**只**写 `config/pricing.json`（没有别的文件被动过）。
    #[test]
    fn valid_candidate_updates_only_the_pricing_file() {
        let root = temp_root("apply-ok");
        let path = pricing_path(&root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, DEFAULT_PRICING_JSON).unwrap();
        let candidate = r#"```json
        {"updated_at":"2026-12-01","models":{"a":{"input":1.5,"cache_read":0.1,"cache_write":0.2,"output":3}}}
        ```"#;
        assert_eq!(
            validate_and_apply_pricing_json(&root, candidate).expect("合法候选必须通过"),
            1
        );
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("\"a\""), "围栏要被剥掉、内容要落盘：{written}");
        assert!(!written.contains("```"), "落盘的不能带围栏：{written}");
        assert!(
            !path.with_file_name("pricing.json.tmp").exists(),
            "临时文件必须被 rename 掉"
        );
        // 只有分类目录 ai 与其中的 pricing.json：没有多出任何兄弟文件。
        let names: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        assert_eq!(names, vec!["pricing.json".to_string()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 负数 / NaN / 超上限的价格一律拒收，且原文件一个字节都不动。
    #[test]
    fn bad_prices_are_rejected_without_touching_the_file() {
        let root = temp_root("apply-bad-price");
        let path = pricing_path(&root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, DEFAULT_PRICING_JSON).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        // 负数与超上限：能解析成数字，必须被**范围校验**拦住（报错要点名字段）。
        for bad in ["-1", "10001"] {
            let candidate = format!(
                r#"{{"models":{{"m":{{"input":{bad},"cache_read":0,"cache_write":0,"output":1}}}}}}"#
            );
            let error = validate_and_apply_pricing_json(&root, &candidate)
                .expect_err(&format!("非法价格 {bad} 必须被拒"));
            assert!(error.contains("input"), "报错要说清哪个字段：{error}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), before, "原文件不得改动");
        }
        // NaN / 无穷大在 JSON 里没有字面量：任何一种写法都必须在解析或范围校验被拒。
        for bad in ["NaN", "1e309"] {
            let candidate = format!(
                r#"{{"models":{{"m":{{"input":{bad},"cache_read":0,"cache_write":0,"output":1}}}}}}"#
            );
            assert!(
                validate_and_apply_pricing_json(&root, &candidate).is_err(),
                "非法数字 {bad} 必须被拒"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), before, "原文件不得改动");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 坏 JSON / 空 `models` / 脚本键都拒收，且不留下临时文件。
    #[test]
    fn malformed_or_empty_models_candidates_are_rejected_cleanly() {
        let root = temp_root("apply-malformed");
        let path = pricing_path(&root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, DEFAULT_PRICING_JSON).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        for candidate in [
            "",
            "{not json",
            "{}",
            r#"{"models":{}}"#,
            r#"{"models":[]}"#,
            r#"{"models":{"m":{"input":1,"cache_read":0,"cache_write":0,"output":1,"script":"calc.exe"}}}"#,
        ] {
            assert!(
                validate_and_apply_pricing_json(&root, candidate).is_err(),
                "必须拒收：{candidate}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        }
        assert!(
            !path.with_file_name("pricing.json.tmp").exists(),
            "被拒的候选不得留下临时文件"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 闸门已被占用时，重入必须立刻返回 `ok:false`；守卫 drop 后闸门自动回到 `false`。
    #[test]
    fn silent_update_is_rejected_while_another_update_is_running() {
        use std::sync::atomic::Ordering;

        PRICING_UPDATING.store(true, Ordering::SeqCst);
        let root = temp_root("pricing-guard");
        let raw = silent_update_pricing_json(&root);
        // 被拒的调用不得释放闸门，否则会两个更新同时跑。
        assert!(
            PRICING_UPDATING.load(Ordering::SeqCst),
            "被拒的调用不得释放闸门"
        );
        PRICING_UPDATING.store(false, Ordering::SeqCst);

        let value: serde_json::Value = serde_json::from_str(&raw).expect("必须是合法 JSON");
        assert_eq!(value["ok"], serde_json::json!(false));
        assert_eq!(value["updated"], serde_json::json!(0));
        assert_eq!(value["error"], serde_json::json!("正在更新价格表，请稍候"));

        // 提前 return 的路径同样靠 RAII 恢复闸门。
        {
            let _guard = PricingUpdateGuard;
        }
        assert!(
            !PRICING_UPDATING.load(Ordering::SeqCst),
            "守卫 drop 后闸门必须回到 false"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 批次 3：内置参考价绝不全 0，且覆盖常见主流模型名。
    #[test]
    fn reference_prices_cover_mainstream_models_and_are_not_all_zero() {
        for needed in [
            "deepseek-chat",
            "deepseek-reasoner",
            "deepseek-flash",
            "deepseek-v4.1-flash",
            "deepseek-v4.1-flash-fast",
            "gpt-4o",
            "gpt-4o-mini",
            "claude-sonnet-4",
            "claude-3-5-sonnet",
        ] {
            let mut found = None;
            for (name, prices) in REFERENCE_PRICES {
                if name == needed {
                    found = Some(prices);
                }
            }
            let prices = found.unwrap_or_else(|| panic!("参考价表必须覆盖 `{needed}`"));
            assert!(prices[0] > 0.0, "`{needed}` 的 input 参考价不得为 0");
            assert!(prices[3] > 0.0, "`{needed}` 的 output 参考价不得为 0");
        }
        // 生成的 JSON 必须能通过同一道定价表校验（用户手改的那份也过这一关）。
        let text = reference_pricing_json("2026-03-01");
        validate_pricing_text(&text).expect("内置参考价必须是一份合法定价表");
        assert!(pricing_has_configured_models(&text));
    }

    /// 批次 3：缺失 / 只有全 0 default 时不算「已配置单价」。
    #[test]
    fn zero_default_only_pricing_is_not_counted_as_configured() {
        assert!(!pricing_has_configured_models(""));
        assert!(!pricing_has_configured_models(
            r#"{"models":{"default":{"input":0,"cache_read":0,"cache_write":0,"output":0}}}"#
        ));
        assert!(pricing_has_configured_models(
            r#"{"models":{"deepseek-chat":{"input":2,"cache_read":0.5,"cache_write":0,"output":8}}}"#
        ));
    }

    /// 批次 3：一键填入参考价只补缺失模型，用户手改过的条目与 holidays 原样保留。
    #[test]
    fn applying_reference_pricing_keeps_manual_edits_and_holidays() {
        let root = temp_root("pricing-reference");
        let path = pricing_path(&root);
        std::fs::create_dir_all(path.parent().expect("父目录")).expect("mkdir");
        std::fs::write(
            &path,
            r#"{
  "holidays": ["2026-01-01"],
  "models": {
    "deepseek-chat": { "input": 99, "cache_read": 1, "cache_write": 0, "output": 99 },
    "my-local-model": { "input": 3, "cache_read": 0, "cache_write": 0, "output": 6 }
  }
}"#,
        )
        .expect("write");

        let count = apply_reference_pricing_json(&root, "2026-03-01").expect("填入参考价");
        assert!(count > 0, "必须补进缺失的参考价模型");
        let text = std::fs::read_to_string(&path).expect("读回");
        validate_pricing_text(&text).expect("写完仍必须是合法定价表");
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        // 手改过的值绝不被参考价覆盖。
        assert_eq!(value["models"]["deepseek-chat"]["input"], serde_json::json!(99));
        assert_eq!(value["models"]["my-local-model"]["output"], serde_json::json!(6));
        // 缺的模型被补上。
        assert!(value["models"]["gpt-4o"]["input"].as_f64().unwrap_or(0.0) > 0.0);
        assert_eq!(value["holidays"], serde_json::json!(["2026-01-01"]));
        assert_eq!(value["updated_at"], serde_json::json!("2026-03-01"));

        // 已填过一次后再拒绝非法的现有表。
        std::fs::write(&path, "not json").expect("write broken");
        assert!(apply_reference_pricing_json(&root, "2026-03-01").is_err());
        assert_eq!(std::fs::read_to_string(&path).expect("原文件未改动"), "not json");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 批次 3：`pricing_state_json` 必须带上参考价与「是否已配价」的判据。
    #[test]
    fn pricing_state_exposes_reference_prices_and_configured_flag() {
        let root = temp_root("pricing-state");
        let state: serde_json::Value =
            serde_json::from_str(&pricing_state_json(&root)).expect("json");
        assert_eq!(state["modelsConfigured"], serde_json::json!(false));
        assert!(state["referenceNote"]
            .as_str()
            .unwrap_or_default()
            .contains("参考价"));
        assert!(state["referenceText"]
            .as_str()
            .unwrap_or_default()
            .contains("deepseek-chat"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
