//! Mind Graph endpoints: retrieve, proposals, review, embedding stats and reindex.

use std::path::Path;

use serde_json::{json, Value};

use super::{body_json, query_param, Response};
use lunac_core::mind_graph;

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
