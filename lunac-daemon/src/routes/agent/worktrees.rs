//! Subagent worktree listing, merge-trace overlay and metrics.

use super::*;

/// M9：把一条 `SubagentRecord` 与最近一次 worktree 合并轨迹合成只读条目。
///
/// 合并轨迹来自 `<root>/logs/subagent-trace.jsonl` 的 `worktree_merge` 行：
/// 终态收口时 core 会先写合并结果再通知父会话，因此这里能读到最终状态。
/// `Inherit`（只读 / 共享工作目录）没有隔离副本，映射为 `readonly`。
pub(super) fn worktree_state_label(state: subagent::SubagentState) -> &'static str {
    match state {
        subagent::SubagentState::Running => "running",
        subagent::SubagentState::Completed => "completed",
        subagent::SubagentState::Failed => "failed",
        subagent::SubagentState::Timeout => "timeout",
        subagent::SubagentState::Killed => "killed",
    }
}

pub(super) fn worktree_merge_trace(root: &Path) -> HashMap<String, Value> {
    let path = lunac_core::paths::logs_dir(root).join("subagent-trace.jsonl");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return HashMap::new();
    };
    let mut latest: HashMap<String, Value> = HashMap::new();
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) != Some("worktree_merge") {
            continue;
        }
        if let Some(child_id) = value.get("childId").and_then(Value::as_str) {
            latest.insert(child_id.to_string(), value);
        }
    }
    latest
}

pub(super) fn worktree_item(record: &subagent::SubagentRecord, trace: Option<&Value>) -> Value {
    let workspace_mode = match record.workspace_mode {
        subagent::WorkspaceMode::Worktree => "worktree",
        subagent::WorkspaceMode::Inherit => "readonly",
    };
    let conflicts: Vec<Value> = trace
        .and_then(|value| value.get("conflicts"))
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .map(|conflict| {
                    json!({
                        "childId": record.child_id,
                        "path": conflict.get("path").and_then(Value::as_str).unwrap_or(""),
                        "reason": conflict
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown"),
                        "baseSha256": conflict
                            .get("baseSha256")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                        "oursSha256": conflict
                            .get("oursSha256")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                        "theirsSha256": conflict
                            .get("theirsSha256")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                        "conflictMarkers": conflict
                            .get("conflictMarkers")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let applied: Vec<String> = trace
        .and_then(|value| value.get("appliedFiles"))
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut changed_files = applied.clone();
    for conflict in &conflicts {
        if let Some(path) = conflict.get("path").and_then(Value::as_str) {
            if !changed_files.iter().any(|known| known == path) {
                changed_files.push(path.to_string());
            }
        }
    }
    let merge_ok = trace.and_then(|value| value.get("ok")).and_then(Value::as_bool);
    let merge_status = if record.workspace_mode == subagent::WorkspaceMode::Inherit {
        "readonly"
    } else if record.state == subagent::SubagentState::Running {
        "running"
    } else if !conflicts.is_empty() || merge_ok == Some(false) {
        "conflict"
    } else if merge_ok == Some(true) {
        "merged"
    } else {
        "pending"
    };
    json!({
        "childId": record.child_id,
        "parentSessionId": record.parent_session_id,
        "role": record.role,
        "profile": record.profile,
        "workspaceMode": workspace_mode,
        "state": worktree_state_label(record.state),
        "worktreePath": record.worktree_path,
        "changedFiles": changed_files,
        "appliedFiles": applied,
        "mergeStatus": merge_status,
        "mergeError": trace
            .and_then(|value| value.get("error"))
            .and_then(Value::as_str)
            .unwrap_or(""),
        "conflicts": conflicts,
        "startedAtMs": record.started_at_ms,
        "finishedAtMs": record.finished_at_ms,
        "elapsedMs": record.elapsed_ms,
        "exitCode": record.exit_code,
        "error": record.error,
    })
}

/// M9：`GET /api/agent/subagents/worktrees?parentSessionId=...`。
///
/// 只读查询：复用 M3 的子代理注册表 + M9 的 worktree 指标快照，并按子代理
/// `childId` 关联合并轨迹里的错误与冲突报告。父会话过滤与 `metrics` 路由同口径。
pub(super) fn subagent_worktrees(root: &Path, target: &str) -> Response {
    let parent = query_param(target, "parentSessionId");
    let metrics = subagent::global().metrics(parent.as_deref());
    let trace = worktree_merge_trace(root);
    let items: Vec<Value> = metrics
        .children
        .iter()
        .map(|record| worktree_item(record, trace.get(&record.child_id)))
        .collect();
    let worktree_metrics = subagent::global().worktree_metrics();
    Response::ok(json!({ "ok": true, "items": items, "metrics": worktree_metrics }))
}

/// M3：`/api/agent/subagents/...` 编排层路由。
///
///   · `POST spawn`        —— 派生受控子代理（深度 / 并发 / 超时 / 预算护栏在 core 层）；
///   · `GET  metrics`      —— 活跃数 / 历史总数 / 峰值并发 / 超时 / 强杀计数；
///   · `GET  worktrees`    —— M9 worktree 列表 / 变更文件 / 冲突报告 / 合并指标；
///   · `GET  events`       —— 排空父会话的终态事件（完成 / 失败 / 超时 / 强杀）；
///   · `POST :childId/kill`—— 进程树强杀单个子代理；
///   · `POST kill-parent`  —— 级联强杀某父会话名下所有子代理。
pub(super) fn subagent_dispatch(
    root: &Path,
    method: &str,
    tail: &str,
    target: &str,
    body: &[u8],
) -> Response {
    let mut parts = tail.split('/');
    let head = parts.next().unwrap_or("");
    match (method, head) {
        ("POST", "spawn") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let request: subagent::SubagentSpawnRequest =
                match serde_json::from_value(value) {
                    Ok(request) => request,
                    Err(error) => {
                        return Response::error(
                            "400 Bad Request",
                            format!("invalid subagent request: {error}"),
                        )
                    }
                };
            match subagent::global().spawn_agent(root, request) {
                Ok(record) => Response::ok(json!({ "ok": true, "subagent": record })),
                Err(error) => Response::error("400 Bad Request", error),
            }
        }
        ("GET", "metrics") => {
            let parent = query_param(target, "parentSessionId");
            let metrics = subagent::global().metrics(parent.as_deref());
            Response::ok(json!({ "ok": true, "metrics": metrics }))
        }
        ("GET", "worktrees") => subagent_worktrees(root, target),
        ("GET", "events") => {
            let parent = query_param(target, "parentSessionId").unwrap_or_default();
            let events = subagent::global().drain_parent_events(&parent);
            Response::ok(json!({ "ok": true, "events": events }))
        }
        ("POST", "kill-parent") => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let parent = value
                .get("parentSessionId")
                .or_else(|| value.get("parent_session_id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if parent.trim().is_empty() {
                return Response::error("400 Bad Request", "parentSessionId is required");
            }
            let killed = subagent::global().kill_children_for_parent(root, parent.trim());
            Response::ok(json!({ "ok": true, "killedCount": killed }))
        }
        ("POST", child_id) if !child_id.is_empty() => {
            if parts.next() != Some("kill") {
                return Response::error("404 Not Found", "unknown subagent action");
            }
            let killed = subagent::global().kill_child(root, child_id);
            Response::ok(json!({ "ok": true, "killed": killed }))
        }
        _ => Response::error("404 Not Found", "unknown subagent action"),
    }
}
