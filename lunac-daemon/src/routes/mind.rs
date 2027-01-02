//! Mind Graph endpoints: retrieve, proposals, review, embedding stats and reindex.

use std::path::Path;

use serde_json::{json, Value};

use super::{body_json, query_param, Response};
use lunac_core::mind_graph;

/// 解析 `- [2026-12-13 · global] 正文` 为独立元数据与干净短标题，杜绝腰斩截断与复读。
fn parse_memory_entry_parts(raw_body: &str, fallback_scope: &str) -> (String, String, String, String) {
    let mut date = String::new();
    let mut scope = fallback_scope.to_string();
    let mut clean = raw_body.trim();
    if let Some(rest) = clean.strip_prefix('[') {
        if let Some(end_bracket) = rest.find(']') {
            let meta = rest[..end_bracket].trim();
            let after = rest[end_bracket + 1..].trim();
            if !after.is_empty() {
                for part in meta.split(['·', '|', ',']) {
                    let p = part.trim();
                    if p.len() >= 8 && p.chars().take(4).all(|c| c.is_ascii_digit()) {
                        date = p.to_string();
                    } else if !p.is_empty() {
                        scope = p.to_string();
                    }
                }
                clean = after;
            }
        }
    }
    // 语义短标题：优先取中文/英文冒号前短语，否则按语义句读截断 <= 20 字
    let title = if let Some((head, _)) = clean.split_once('：').or_else(|| clean.split_once(": ")) {
        let h = head.trim();
        if h.chars().count() >= 2 && h.chars().count() <= 24 {
            h.to_string()
        } else {
            clean.chars().take(20).collect::<String>()
        }
    } else if clean.chars().count() <= 24 {
        clean.to_string()
    } else {
        let cut: String = clean.chars().take(20).collect();
        format!("{cut}…")
    };
    (date, scope, title, clean.to_string())
}

/// `GET /api/mind/graph`：聚合长期记忆（`state/memory/MEMORY.md` + `pages/*.md`）与
/// `mind.db` 记忆节点，供前端 `MemoryTab` 与记忆管理面板实时展示，不再 404。
pub fn graph(root: &Path) -> Response {
    let mut nodes: Vec<Value> = Vec::new();
    let mem_dir = lunac_core::paths::ai_memory_dir(root);

    let mut parse_md_file = |path: &Path, page_label: &str, default_kind: &str| {
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let mut current_heading = page_label.to_string();
        for (line_idx, raw_line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(h) = line.strip_prefix('#') {
                let title = h.trim_start_matches('#').trim();
                if !title.is_empty() {
                    current_heading = title.to_string();
                }
                continue;
            }
            let body = line
                .strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))
                .unwrap_or(line)
                .trim();
            if body.is_empty() {
                continue;
            }
            let kind = infer_memory_kind(&current_heading, body, default_kind);
            let (date, scope, title, clean_body) = parse_memory_entry_parts(body, page_label);
            let id = format!(
                "mem:{}:{}:{}",
                page_label,
                line_idx + 1,
                simple_hash(body)
            );
            nodes.push(json!({
                "id": id,
                "title": title,
                "summary": clean_body,
                "content": clean_body,
                "date": date,
                "scope": scope,
                "kind": kind,
                "source": page_label,
                "file": path.file_name().and_then(|s| s.to_str()).unwrap_or("MEMORY.md"),
                "line": line_idx + 1,
            }));
        }
    };

    parse_md_file(&mem_dir.join("MEMORY.md"), "global", "convention");
    let pages_dir = mem_dir.join("pages");
    if let Ok(entries) = std::fs::read_dir(&pages_dir) {
        let mut files: Vec<std::path::PathBuf> = entries
            .filter_map(|e| e.ok().map(|entry| entry.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
            .collect();
        files.sort();
        for file in files {
            let stem = file
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("notes")
                .to_string();
            let default_kind = infer_memory_kind(&stem, "", "project");
            parse_md_file(&file, &stem, default_kind);
        }
    }

    // 同时把 mind.db 里已存储的记忆节点并入视图（不覆盖 MEMORY.md 的高优先级事实）。
    if let Ok(recall) = mind_graph::retrieve(
        root,
        &mind_graph::MindQuery {
            text: String::new(),
            scope: "global".to_string(),
            project: None,
            allowed_tools: Vec::new(),
            limit: 120,
            now_ms: Some(now_ms_epoch() as i64),
        },
    ) {
        let recall_json = recall.to_json();
        if let Some(items) = recall_json
            .get("items")
            .or_else(|| recall_json.get("nodes"))
            .and_then(Value::as_array)
        {
            for item in items {
                let id = item.get("id").and_then(Value::as_str).unwrap_or("");
                if id.is_empty() {
                    continue;
                }
                let title = item
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("记忆节点");
                let body = item
                    .get("body")
                    .or_else(|| item.get("summary"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let kind = item.get("kind").and_then(Value::as_str).unwrap_or("other");
                nodes.push(json!({
                    "id": id,
                    "title": title,
                    "summary": body,
                    "content": body,
                    "kind": kind,
                    "source": "mind.db",
                }));
            }
        }
    }

    Response::ok(json!({
        "ok": true,
        "nodes": nodes,
        "count": nodes.len(),
    }))
}

fn infer_memory_kind(heading: &str, body: &str, fallback: &str) -> &'static str {
    let combined = format!("{heading} {body}").to_ascii_lowercase();
    if combined.contains("偏好")
        || combined.contains("习惯")
        || combined.contains("语气")
        || combined.contains("prefer")
    {
        "preference"
    } else if combined.contains("规则")
        || combined.contains("规范")
        || combined.contains("约定")
        || combined.contains("禁止")
        || combined.contains("必须")
        || combined.contains("rule")
        || combined.contains("convention")
    {
        "convention"
    } else if combined.contains("项目")
        || combined.contains("仓库")
        || combined.contains("env")
        || combined.contains("环境")
        || combined.contains("构建")
        || combined.contains("测试")
        || combined.contains("project")
    {
        "project"
    } else {
        match fallback {
            "preference" => "preference",
            "convention" => "convention",
            "project" => "project",
            _ => "other",
        }
    }
}

fn simple_hash(text: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// `POST /api/mind/memory/delete`：真删除一条 `MEMORY.md` / `pages/*.md` 中的长期记忆条目。
/// body: `{ "id": "mem:<source>:<line>:<hash>" }` 或 `{ "content": "<text>" }`。
pub fn memory_delete(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let id = value.get("id").and_then(Value::as_str).unwrap_or("").trim();
    let content = value
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let mem_dir = lunac_core::paths::ai_memory_dir(root);

    let mut targets = vec![mem_dir.join("MEMORY.md")];
    if let Ok(entries) = std::fs::read_dir(mem_dir.join("pages")) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|s| s.to_str()) == Some("md") {
                targets.push(p);
            }
        }
    }

    let wanted_hash = id.rsplit(':').next().unwrap_or("");
    let mut removed = false;
    for path in targets {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let mut kept: Vec<&str> = Vec::new();
        let mut changed = false;
        for raw_line in text.trim_start_matches('\u{feff}').lines() {
            let body_line = raw_line
                .trim()
                .strip_prefix("- ")
                .or_else(|| raw_line.trim().strip_prefix("* "))
                .unwrap_or(raw_line.trim())
                .trim();
            let hit_hash = !wanted_hash.is_empty()
                && id.starts_with("mem:")
                && simple_hash(body_line) == wanted_hash;
            let hit_text = !content.is_empty() && body_line == content;
            if hit_hash || hit_text {
                changed = true;
                removed = true;
                continue;
            }
            kept.push(raw_line);
        }
        if changed {
            let next = if kept.is_empty() {
                String::new()
            } else {
                format!("{}\n", kept.join("\n"))
            };
            if let Err(err) = std::fs::write(&path, next) {
                return Response::error("500 Internal Server Error", format!("写回记忆文件失败：{err}"));
            }
        }
    }

    Response::ok(json!({
        "ok": true,
        "deleted": removed,
        "id": id,
    }))
}

/// `POST /api/mind/memory/add`：从前端手动追加一条长期记忆到 `MEMORY.md`（或指定页）。
pub fn memory_add(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let content = value
        .get("content")
        .or_else(|| value.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if content.is_empty() {
        return Response::error("400 Bad Request", "content is required");
    }
    let mem_dir = lunac_core::paths::ai_memory_dir(root);
    if let Err(err) = std::fs::create_dir_all(&mem_dir) {
        return Response::error("500 Internal Server Error", format!("创建记忆目录失败：{err}"));
    }
    let target = mem_dir.join("MEMORY.md");
    let mut existing = std::fs::read_to_string(&target).unwrap_or_default();
    if !existing.is_empty() && !existing.ends_with('\n') {
        existing.push('\n');
    }
    let bullet = if content.starts_with("- ") {
        content.to_string()
    } else {
        format!("- [global] {content}")
    };
    existing.push_str(&bullet);
    existing.push('\n');
    if let Err(err) = std::fs::write(&target, existing) {
        return Response::error("500 Internal Server Error", format!("写入长期记忆失败：{err}"));
    }
    Response::ok(json!({
        "ok": true,
        "saved": bullet,
    }))
}

/// `POST /api/mind/memory/evolve`：长期记忆 ↔ 自我演进双向通道。
/// 原子更新记忆正文（原内容 → 新内容 + 给模型的具体方向）并追加演进溯源日志。
pub fn memory_evolve(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(v) => v,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let id = value.get("id").and_then(Value::as_str).unwrap_or("").trim();
    let before = value.get("beforeText").and_then(Value::as_str).unwrap_or("").trim();
    let after = value.get("afterText").and_then(Value::as_str).unwrap_or("").trim();
    let direction = value.get("direction").and_then(Value::as_str).unwrap_or("").trim();
    let scope = value.get("scope").and_then(Value::as_str).unwrap_or("global").trim();
    if after.is_empty() {
        return Response::error("400 Bad Request", "afterText is required");
    }
    let mem_dir = lunac_core::paths::ai_memory_dir(root);
    let _ = std::fs::create_dir_all(&mem_dir);
    let formatted_line = if direction.is_empty() {
        format!("- [{scope}] {after}")
    } else {
        format!("- [{scope}] {after}（模型方向：{direction}）")
    };

    let wanted_hash = id.rsplit(':').next().unwrap_or("");
    let mut updated = false;
    let mut candidates = vec![mem_dir.join("MEMORY.md")];
    if let Ok(entries) = std::fs::read_dir(mem_dir.join("pages")) {
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) == Some("md") {
                candidates.push(p);
            }
        }
    }
    for path in candidates {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let mut changed = false;
        let mut out_lines: Vec<String> = Vec::new();
        for raw_line in text.trim_start_matches('\u{feff}').lines() {
            let body_line = raw_line
                .trim()
                .strip_prefix("- ")
                .or_else(|| raw_line.trim().strip_prefix("* "))
                .unwrap_or(raw_line.trim());
            let hit_hash = !wanted_hash.is_empty()
                && id.starts_with("mem:")
                && simple_hash(body_line) == wanted_hash;
            let hit_before = !before.is_empty() && body_line.contains(before);
            if !changed && (hit_hash || hit_before) {
                changed = true;
                updated = true;
                out_lines.push(formatted_line.clone());
            } else {
                out_lines.push(raw_line.to_string());
            }
        }
        if changed {
            let next = format!("{}\n", out_lines.join("\n"));
            if let Err(err) = std::fs::write(&path, next) {
                return Response::error("500 Internal Server Error", format!("更新记忆文件失败：{err}"));
            }
            break;
        }
    }
    if !updated {
        let target = mem_dir.join("MEMORY.md");
        let mut existing = std::fs::read_to_string(&target).unwrap_or_default();
        if !existing.is_empty() && !existing.ends_with('\n') {
            existing.push('\n');
        }
        existing.push_str(&formatted_line);
        existing.push('\n');
        let _ = std::fs::write(&target, existing);
    }
    // 写入演进溯源日志，供自我演进面板展示「原内容 → 新内容 + 模型方向」
    let log_path = mem_dir.join("evolution-log.jsonl");
    let record = json!({
        "ts": now_ms_epoch(),
        "id": id,
        "scope": scope,
        "beforeText": before,
        "afterText": after,
        "direction": direction,
    });
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
    {
        use std::io::Write;
        let _ = writeln!(f, "{}", record);
    }
    Response::ok(json!({
        "ok": true,
        "updated": updated,
        "saved": formatted_line,
    }))
}

/// `POST /api/mind/dream`：手动触发一次可回滚的「做梦整理」。
pub fn dream(root: &Path) -> Response {
    match lunac_core::mind_dream::run_dream_cycle(root) {
        Ok(report) => Response::ok(report),
        Err(err) => Response::error("500 Internal Server Error", err),
    }
}

/// `POST /api/mind/dream/rollback`：一键回滚最近一次做梦整理快照。
pub fn dream_rollback(root: &Path) -> Response {
    match lunac_core::mind_dream::rollback_last_dream(root) {
        Ok(report) => Response::ok(report),
        Err(err) => Response::error("400 Bad Request", err),
    }
}

pub fn retrieve(root: &Path, body: &[u8]) -> Response {
    let raw = match std::str::from_utf8(body) {
        Ok(raw) => raw,
        Err(error) => return Response::error("400 Bad Request", format!("body is not UTF-8: {error}")),
    };
    let query = match mind_graph::MindQuery::from_json(raw) {
        Ok(query) => query,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match mind_graph::retrieve(root, &query) {
        Ok(recall) => {
            let mut value = recall.to_json();
            value["ok"] = json!(true);
            value["error"] = json!("");
            Response::ok(value)
        }
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub fn proposals(root: &Path, target: &str) -> Response {
    let status = query_param(target, "status").unwrap_or_default();
    Response::ok(json!({
        "ok": true,
        "proposals": super::parse_json_string_or(&mind_graph::list_proposals_json(root, &status)),
    }))
}

pub fn review(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(id) = value.get("id").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "id is required");
    };
    let approve = value.get("approve").and_then(Value::as_bool).unwrap_or(false);
    let edited = value
        .get("text")
        .or_else(|| value.get("afterText"))
        .and_then(Value::as_str);
    let result = mind_graph::review_proposal_with_text_json(root, id, approve, edited);
    Response::ok(json!({
        "ok": true,
        "result": super::parse_json_string_or(&result),
    }))
}

/// `POST /api/mind/delete`：真删除一条提案（物理删行 + 指纹拉黑，永不复活）。
///
/// body `{ "id": "<proposal_id>" }`；不存在返回 404。
pub fn delete(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(id) = value.get("id").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "id is required");
    };
    let result = mind_graph::delete_proposal_json(root, id);
    let parsed: Value = serde_json::from_str(&result)
        .unwrap_or_else(|_| json!({ "ok": false, "deleted": false, "error": result.clone() }));
    if parsed.get("ok").and_then(Value::as_bool) == Some(true) {
        return Response::ok(parsed);
    }
    let reason = parsed
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("delete failed")
        .to_string();
    if reason.contains("提案不存在") {
        Response::error("404 Not Found", reason)
    } else {
        Response::error("500 Internal Server Error", reason)
    }
}

pub fn embed_stats(root: &Path) -> Response {
    match mind_graph::embedding_stats_json(root) {
        Ok(value) => Response::ok(json!({ "ok": true, "stats": value })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub fn reindex(root: &Path) -> Response {
    match mind_graph::reindex_embeddings(root) {
        Ok(count) => Response::ok(json!({ "ok": true, "reindexed": count })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub fn stats(root: &Path) -> Response {
    Response::ok(json!({
        "ok": true,
        "stats": super::parse_json_string_or(&mind_graph::stats_json(root)),
    }))
}

/// `POST /api/mind/distill`：一键从近期会话提炼待审建议。
///
/// body 可带 `{ "limit": 10 }`（缺省 / 0 = 默认 10 条）。只写 `mind_proposals`
/// 的 `pending` 行，不自动改活跃人格 / 技能；重复调用幂等。
pub fn distill(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let limit = value
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(u32::MAX as u64) as usize;
    match mind_graph::distill_recent_sessions(root, limit) {
        Ok(report) => Response::ok(json!({
            "ok": true,
            "sessionsScanned": report.sessions_scanned,
            "proposalsCreated": report.proposals_created,
            "pendingTotal": report.pending_total,
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

/// `GET /api/mind/policies`：已持久化的自学习行为策略列表。
///
/// 只读 `<data_root>/config/ai/learned-policies.json`；缺失 / 损坏一律返回空表
/// （绝不 500 —— 策略账本读不出来不该挡住设置页）。
pub fn policies(root: &Path) -> Response {
    let items = lunac_agent::self_learning::load_policies(root);
    Response::ok(json!({
        "ok": true,
        "policies": policy_items(&items),
    }))
}

/// `POST /api/mind/policies/reflect`：基于 `cache/agent-telemetry.jsonl` 执行一次
/// 空闲反思提炼，落盘后返回最新策略列表（幂等：同一份遥测不会重复生成候选）。
pub fn policies_reflect(root: &Path) -> Response {
    use lunac_agent::self_learning as sl;

    let records = sl::load_telemetry_records(root);
    let existing = sl::load_policies(root);
    let now_ms = now_ms_epoch();
    let learned = sl::reflect_from_telemetry(&records, &existing, now_ms);
    if let Err(error) = sl::save_policies(root, &learned) {
        return Response::error("500 Internal Server Error", error.to_string());
    }
    Response::ok(json!({
        "ok": true,
        "recordsScanned": records.len(),
        "policies": policy_items(&learned),
    }))
}

/// `POST /api/mind/policies/review`：人类主权批准或回滚单条策略。
///
/// body `{ "id": "<policy id>", "action": "approve" | "rollback" }`。
pub fn policies_review(root: &Path, body: &[u8]) -> Response {
    use lunac_agent::self_learning as sl;

    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(id) = value.get("id").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "id is required");
    };
    let action = value
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if action != "approve" && action != "rollback" {
        return Response::error("400 Bad Request", "action must be approve or rollback");
    }
    let mut policies = sl::load_policies(root);
    let now_ms = now_ms_epoch();
    let changed = if action == "approve" {
        sl::approve_policy(&mut policies, id, now_ms)
    } else {
        sl::rollback_policy(&mut policies, id, now_ms)
    };
    if !changed {
        return Response::error("404 Not Found", "policy_not_found");
    }
    if let Err(error) = sl::save_policies(root, &policies) {
        return Response::error("500 Internal Server Error", error.to_string());
    }
    Response::ok(json!({
        "ok": true,
        "action": action,
        "policies": policy_items(&policies),
    }))
}

/// 策略账本用的墙上时钟（毫秒）。纯观测时间戳，不参与任何判定。
fn now_ms_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// 策略的线上面（`scope` / `state` 同时给出机器可读键，前端只做展示映射）。
fn policy_items(policies: &[lunac_agent::self_learning::LearnedPolicy]) -> Vec<Value> {
    use lunac_agent::self_learning::PolicyScope;

    policies
        .iter()
        .map(|policy| {
            let (scope_kind, workspace) = match &policy.scope {
                PolicyScope::Global => ("global", String::new()),
                PolicyScope::Workspace(hash) => ("workspace", hash.clone()),
            };
            json!({
                "id": policy.id,
                "scope": scope_kind,
                "workspace": workspace,
                "trigger": policy.trigger,
                "rule": policy.rule,
                "state": policy.state.as_str(),
                "evidenceCount": policy.evidence_count,
                "positiveTrials": policy.positive_trials,
                "negativeTrials": policy.negative_trials,
                "baselineAvgMs": policy.baseline_avg_ms,
                "observedAvgMs": policy.observed_avg_ms,
                "createdAtMs": policy.created_at_ms,
                "updatedAtMs": policy.updated_at_ms,
            })
        })
        .collect()
}

/// `GET /api/mind/checkpoints?session=<id>`：当前会话仍活跃的情景检查点目录。
///
/// 只返回 `status = active` 的卡片（`superseded` / `cold` 已被
/// `active_checkpoint_catalog` 过滤），供前端展示「这次长任务还记得哪些章节」。
pub fn checkpoints(root: &Path, target: &str) -> Response {
    let session = query_param(target, "session").unwrap_or_default();
    let session = session.trim();
    if session.is_empty() {
        return Response::error("400 Bad Request", "session is required");
    }
    match lunac_core::active_checkpoint_catalog(root, session, 50) {
        Ok(items) => {
            let catalog: Vec<Value> = items
                .into_iter()
                .map(|(id, title, tags)| json!({ "id": id, "title": title, "tags": tags }))
                .collect();
            Response::ok(json!({
                "ok": true,
                "session": session,
                "active_checkpoint_catalog": catalog,
            }))
        }
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Phase 8 · P8-1：`GET /api/mind/policies` + `reflect` + `review` 全链路。
    ///
    /// 立案 → 反射提炼（幂等）→ 人类主权批准 → 回滚，全程落盘在临时数据根。
    #[test]
    fn policies_routes_reflect_and_review_round_trip() {
        let root = std::env::temp_dir().join(format!(
            "lunac-daemon-mind-policies-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        // 空账本：GET 返回空列表，不报错。
        let empty = super::super::dispatch(&root, "GET", "/api/mind/policies", &[]);
        assert_eq!(empty.status, "200 OK");
        let value: Value = serde_json::from_str(&empty.body).unwrap();
        assert_eq!(value["ok"], json!(true));
        assert_eq!(value["policies"].as_array().unwrap().len(), 0);

        // 无遥测时反思：0 条记录、不产生策略。
        let idle = super::super::dispatch(&root, "POST", "/api/mind/policies/reflect", &[]);
        assert_eq!(idle.status, "200 OK");
        let idle_value: Value = serde_json::from_str(&idle.body).unwrap();
        assert_eq!(idle_value["recordsScanned"], json!(0));
        assert_eq!(idle_value["policies"].as_array().unwrap().len(), 0);

        // 写两条命中「延迟动手」的遥测（同工作区指纹）。
        let hash = "abcdef012345";
        for i in 0..2u32 {
            let rec = lunac_agent::telemetry::TurnTelemetry {
                session_id: format!("s{i}"),
                workspace_hash: hash.to_string(),
                first_edit_turn: Some(28),
                elapsed_ms: 1_200,
                ..lunac_agent::telemetry::TurnTelemetry::default()
            };
            lunac_agent::telemetry::append_telemetry(&root, &rec).unwrap();
        }

        let reflected = super::super::dispatch(&root, "POST", "/api/mind/policies/reflect", &[]);
        assert_eq!(reflected.status, "200 OK");
        let reflected_value: Value = serde_json::from_str(&reflected.body).unwrap();
        assert_eq!(reflected_value["recordsScanned"], json!(2));
        let items = reflected_value["policies"].as_array().unwrap();
        assert_eq!(items.len(), 1, "一条候选策略：{}", reflected.body);
        assert_eq!(items[0]["state"], json!("shadow"));
        assert_eq!(items[0]["scope"], json!("workspace"));
        assert_eq!(items[0]["workspace"], json!(hash));
        assert_eq!(items[0]["trigger"], json!("late_first_edit"));
        assert_eq!(
            items[0]["rule"],
            json!("调研达 20 轮先列修改清单并落盘首块代码")
        );
        assert_eq!(items[0]["evidenceCount"], json!(2));
        let id = items[0]["id"].as_str().unwrap().to_string();

        // 再次反思：幂等，不重复生成。
        let again = super::super::dispatch(&root, "POST", "/api/mind/policies/reflect", &[]);
        let again_value: Value = serde_json::from_str(&again.body).unwrap();
        assert_eq!(again_value["policies"].as_array().unwrap().len(), 1);

        // 人类主权批准 ⇒ active。
        let approve_body = json!({ "id": id, "action": "approve" }).to_string();
        let approved = super::super::dispatch(
            &root,
            "POST",
            "/api/mind/policies/review",
            approve_body.as_bytes(),
        );
        assert_eq!(approved.status, "200 OK");
        let approved_value: Value = serde_json::from_str(&approved.body).unwrap();
        assert_eq!(approved_value["policies"][0]["state"], json!("active"));

        // 人工回滚 ⇒ rolled_back。
        let rollback_body = json!({ "id": id, "action": "rollback" }).to_string();
        let rolled = super::super::dispatch(
            &root,
            "POST",
            "/api/mind/policies/review",
            rollback_body.as_bytes(),
        );
        assert_eq!(rolled.status, "200 OK");
        let rolled_value: Value = serde_json::from_str(&rolled.body).unwrap();
        assert_eq!(rolled_value["policies"][0]["state"], json!("rolled_back"));

        // 落盘已生效：GET 读回同一条。
        let listed = super::super::dispatch(&root, "GET", "/api/mind/policies", &[]);
        let listed_value: Value = serde_json::from_str(&listed.body).unwrap();
        assert_eq!(listed_value["policies"][0]["state"], json!("rolled_back"));

        // 未知 id ⇒ 404；非法 action ⇒ 400。
        let missing = super::super::dispatch(
            &root,
            "POST",
            "/api/mind/policies/review",
            json!({ "id": "nope", "action": "approve" }).to_string().as_bytes(),
        );
        assert!(missing.status.starts_with("404"), "未知 id 必须 404");
        let bad_action = super::super::dispatch(
            &root,
            "POST",
            "/api/mind/policies/review",
            json!({ "id": id, "action": "delete" }).to_string().as_bytes(),
        );
        assert!(bad_action.status.starts_with("400"), "非法 action 必须 400");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn checkpoints_route_returns_the_active_catalog() {
        let root = std::env::temp_dir().join(format!(
            "lunac-daemon-mind-cp-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let id = lunac_core::archive_checkpoint(
            &root,
            "sess-cp",
            "长程迁移",
            "压缩归档",
            "## Goal\n迁移 Electron v3",
            &[],
            None,
        )
        .unwrap();
        let response = checkpoints(&root, "/api/mind/checkpoints?session=sess-cp");
        assert_eq!(response.status, "200 OK");
        let value: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(value["ok"], json!(true));
        assert_eq!(value["session"], json!("sess-cp"));
        assert_eq!(value["active_checkpoint_catalog"][0]["id"], json!(id));
        assert_eq!(value["active_checkpoint_catalog"][0]["title"], json!("压缩归档"));

        let missing = checkpoints(&root, "/api/mind/checkpoints");
        assert!(missing.status.starts_with("400"), "缺 session 必须 400");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `POST /api/mind/distill`：有真实会话历史时必须稳定产出 pending 建议，
    /// 再次调用幂等不重复（不出重复垃圾条目）。
    #[test]
    fn distill_route_creates_pending_proposals_and_is_idempotent() {
        let root = std::env::temp_dir().join(format!(
            "lunac-daemon-mind-distill-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let session = json!({
            "id": "sess-distill-route",
            "title": "修复登录超时",
            "workspace": "D:\\work\\lunac",
            "createdAt": 1,
            "updatedAt": 20,
            "steps": [
                {"kind": "user", "text": "登录接口又超时了，不对，先看日志"},
                {"kind": "toolUse", "name": "Read", "detail": "{}"},
                {"kind": "toolResult", "text": "error: timeout"},
                {"kind": "toolUse", "name": "Edit", "detail": "{}"},
                {"kind": "toolResult", "text": "ok"},
                {"kind": "assistant", "text": "已把超时重试改成指数退避并补上日志。"}
            ],
            "messages": []
        });
        lunac_core::chat_history::upsert(&root, &session).unwrap();

        let body = json!({"limit": 10}).to_string();
        let first = super::super::dispatch(&root, "POST", "/api/mind/distill", body.as_bytes());
        assert_eq!(first.status, "200 OK");
        let value: Value = serde_json::from_str(&first.body).unwrap();
        assert_eq!(value["ok"], json!(true));
        assert_eq!(value["sessionsScanned"], json!(1));
        assert!(
            value["proposalsCreated"].as_u64().unwrap_or(0) >= 1,
            "必须稳定产出建议：{}",
            first.body
        );
        assert!(value["pendingTotal"].as_u64().unwrap_or(0) >= 1);

        // 再点一次：幂等，不重复生成条目。
        let second = super::super::dispatch(&root, "POST", "/api/mind/distill", body.as_bytes());
        assert_eq!(second.status, "200 OK");
        let again: Value = serde_json::from_str(&second.body).unwrap();
        assert_eq!(again["sessionsScanned"], json!(1));
        assert_eq!(again["proposalsCreated"], json!(0), "重复提炼不得新增建议");
        assert_eq!(again["pendingTotal"], value["pendingTotal"], "待审总数不变");

        // 空 body 走默认 10 条。
        let empty = super::super::dispatch(&root, "POST", "/api/mind/distill", &[]);
        assert_eq!(empty.status, "200 OK");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `POST /api/mind/delete`：真删除提案后列表查不到，再次提炼不会复活。
    #[test]
    fn delete_route_removes_proposal_and_blocks_resurrection() {
        let root = std::env::temp_dir().join(format!(
            "lunac-daemon-mind-delete-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let session = json!({
            "id": "sess-mind-delete",
            "title": "修复登录超时",
            "workspace": "D:\\work\\lunac",
            "createdAt": 1,
            "updatedAt": 20,
            "steps": [
                {"kind": "user", "text": "登录接口又超时了，不对，先看日志"},
                {"kind": "toolUse", "name": "Read", "detail": "{}"},
                {"kind": "toolResult", "text": "error: timeout"},
                {"kind": "toolUse", "name": "Edit", "detail": "{}"},
                {"kind": "toolResult", "text": "ok"},
                {"kind": "assistant", "text": "已把超时重试改成指数退避并补上日志。"}
            ],
            "messages": []
        });
        lunac_core::chat_history::upsert(&root, &session).unwrap();
        let distilled = lunac_core::mind_graph::distill_recent_sessions(&root, 10).unwrap();
        assert!(distilled.pending_total >= 1, "必须先有可删的待审提案");
        let listed: Value =
            serde_json::from_str(&mind_graph::list_proposals_json(&root, "all")).unwrap();
        let id = listed["proposals"][0]["id"].as_str().unwrap().to_string();

        let response = delete(&root, json!({ "id": id }).to_string().as_bytes());
        assert_eq!(response.status, "200 OK");
        let deleted: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(deleted["ok"], json!(true));
        assert_eq!(deleted["deleted"], json!(true));
        assert_eq!(deleted["id"], json!(id));

        let after: Value =
            serde_json::from_str(&mind_graph::list_proposals_json(&root, "all")).unwrap();
        assert!(
            after["proposals"].as_array().unwrap().is_empty(),
            "真删除后列表必须查不到"
        );

        // 再次提炼：同一条提案不得复活。
        let again = lunac_core::mind_graph::distill_recent_sessions(&root, 10).unwrap();
        assert_eq!(again.pending_total, 0, "已删提案不得被重新写回来");

        // 缺 id -> 400；未知 id -> 404。
        let missing_id = delete(&root, b"{}");
        assert!(missing_id.status.starts_with("400"), "缺 id 必须 400");
        let unknown = delete(&root, json!({ "id": "prop:nope" }).to_string().as_bytes());
        assert!(unknown.status.starts_with("404"), "未知 id 必须 404");
        let _ = std::fs::remove_dir_all(&root);
    }
}
