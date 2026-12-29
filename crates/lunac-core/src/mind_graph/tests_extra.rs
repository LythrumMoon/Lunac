//! `mind_graph` 单测（后半）：人格镜像、混合检索、提炼与提案迁移。

use std::collections::BTreeSet;

use rusqlite::Connection;
use serde_json::{json, Value};

use super::*;
use super::tests::*;

#[test]
fn sync_personas_store_keeps_strict_scope_firewall() {
    let root = temp_root("persona-sync");
    let store = json!({
        "activeAiId": "ai-one",
        "activePetId": "pet-one",
        "personas": [
            {"id": "ai-one", "name": "AI Alpha", "scope": "ai",
             "role": "alpha", "prompt": "aionlyalpha"},
            {"id": "pet-one", "name": "Pet Beta", "scope": "pet",
             "role": "beta", "prompt": "petonlybeta"},
            {"id": "both-one", "name": "Shared Gamma", "scope": "both",
             "role": "gamma", "prompt": "sharedgamma"}
        ]
    });
    assert_eq!(sync_personas_store(&root, &store).unwrap(), 3);

    let conn = open(&root).unwrap();
    assert_eq!(
        load_node(&conn, "persona:ai-one").unwrap().unwrap().scope,
        "ai"
    );
    assert_eq!(
        load_node(&conn, "persona:pet-one").unwrap().unwrap().scope,
        "pet"
    );
    assert_eq!(
        load_node(&conn, "persona:both-one").unwrap().unwrap().scope,
        "global",
        "both 必须映射到 global"
    );
    drop(conn);

    // AI 检索看得到 ai / global，永远看不到 pet。
    let ai = retrieve(&root, &query("aionlyalpha", "ai")).unwrap();
    assert!(ai.primary_nodes.iter().any(|item| item.id == "persona:ai-one"));
    let ai_shared = retrieve(&root, &query("sharedgamma", "ai")).unwrap();
    assert!(ai_shared
        .primary_nodes
        .iter()
        .any(|item| item.id == "persona:both-one"));
    let ai_peek_pet = retrieve(&root, &query("petonlybeta", "ai")).unwrap();
    assert!(ai_peek_pet
        .primary_nodes
        .iter()
        .all(|item| item.id != "persona:pet-one"));

    // 桌宠检索看得到 pet / global，永远看不到 ai。
    let pet = retrieve(&root, &query("petonlybeta", "pet")).unwrap();
    assert!(pet
        .primary_nodes
        .iter()
        .any(|item| item.id == "persona:pet-one"));
    let pet_peek_ai = retrieve(&root, &query("aionlyalpha", "pet")).unwrap();
    assert!(pet_peek_ai
        .primary_nodes
        .iter()
        .all(|item| item.id != "persona:ai-one"));

    // 人格库里删掉的预设必须从镜像里消失，且不留悬空边。
    let trimmed = json!({
        "personas": [
            {"id": "ai-one", "name": "AI Alpha", "scope": "ai",
             "role": "alpha", "prompt": "aionlyalpha"}
        ]
    });
    sync_personas_store(&root, &trimmed).unwrap();
    let conn = open(&root).unwrap();
    assert!(load_node(&conn, "persona:pet-one").unwrap().is_none());
    let dangling: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mind_edges
                  WHERE src_id NOT IN (SELECT id FROM mind_nodes)
                     OR dst_id NOT IN (SELECT id FROM mind_nodes)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(dangling, 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn hybrid_retrieval_finds_vector_overlap_and_keeps_all_invariants() {
    let root = temp_root("hybrid");
    // 查询词 `记忆检索` 与这些节点的 3-gram / LIKE 子串都不匹配，只能靠向量召回。
    upsert_node(
        &root,
        &node("ai:mem", "semantic", "ai", "长期记忆", "记忆与召回机制"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("pet:mem", "semantic", "pet", "长期记忆", "记忆与召回机制"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node(
            "proj:b:mem",
            "semantic",
            "project:B",
            "长期记忆",
            "记忆与召回机制",
        ),
    )
    .unwrap();
    let mut capability = node("cap:mem", "capability", "ai", "MemoryRecall", "记忆与召回机制");
    capability.effect_class = "reversible_write".to_string();
    upsert_node(&root, &capability).unwrap();

    let conn = open(&root).unwrap();
    let lexical = seed_nodes(&conn, "记忆检索", 64).unwrap();
    assert!(
        lexical.iter().all(|item| item.id != "ai:mem"),
        "FTS5 trigram / LIKE 必须确实匹配不到，才能证明是向量召回"
    );
    drop(conn);

    let mut ai_query = query("记忆检索", "ai");
    ai_query.limit = 8;
    let recall = retrieve(&root, &ai_query).unwrap();
    assert_eq!(recall.retrieval_mode, "hybrid_rrf");
    let primary = ids(&recall.primary_nodes);
    assert!(primary.contains(&"ai:mem".to_string()), "向量召回必须命中同域节点");
    assert!(
        !primary.contains(&"pet:mem".to_string()),
        "Scope Firewall：ai 绝不能读到 pet 向量"
    );
    assert!(
        !primary.contains(&"proj:b:mem".to_string()),
        "Scope Firewall：project:B 绝不能泄进 ai"
    );
    assert!(
        !primary.contains(&"cap:mem".to_string()),
        "Privilege Monotonicity：未授权的 Capability 不能借向量召回提权"
    );

    let mut allowed = query("记忆检索", "ai");
    allowed.limit = 8;
    allowed.allowed_tools = vec!["cap:mem".to_string()];
    let allowed_recall = retrieve(&root, &allowed).unwrap();
    assert!(
        ids(&allowed_recall.primary_nodes).contains(&"cap:mem".to_string()),
        "显式授权后 Capability 才能被向量召回"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn detach_prefix_clears_embeddings_without_orphans() {
    let root = temp_root("detach-embed");
    upsert_node(
        &root,
        &node("pack:a", "capability", "ai", "PackA", "插件 A"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("pack:b", "procedure", "ai", "PackB", "插件技能 B"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("keep:1", "semantic", "ai", "保留", "不属于任何包"),
    )
    .unwrap();
    let conn = open(&root).unwrap();
    let before: i64 = conn
        .query_row("SELECT COUNT(*) FROM mind_embeddings", [], |row| row.get(0))
        .unwrap();
    assert_eq!(before, 3);
    drop(conn);

    let report = detach_prefix(&root, "pack:").unwrap();
    assert_eq!(report.nodes_removed, 2);
    let conn = open(&root).unwrap();
    let orphans: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mind_embeddings
                  WHERE node_id NOT IN (SELECT id FROM mind_nodes)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(orphans, 0, "detach_prefix 后不能留下任何孤儿向量");
    let pack_vectors: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mind_embeddings WHERE node_id LIKE 'pack:%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pack_vectors, 0);
    let keep: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mind_embeddings WHERE node_id = 'keep:1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(keep, 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn reindex_embeddings_backfills_legacy_nodes_and_reports_full_coverage() {
    let root = temp_root("reindex");
    upsert_node(
        &root,
        &node("r1", "semantic", "ai", "旧节点一", "历史遗留节点一"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("r2", "semantic", "ai", "旧节点二", "历史遗留节点二"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("r3", "semantic", "ai", "旧节点三", "历史遗留节点三"),
    )
    .unwrap();
    let conn = open(&root).unwrap();
    conn.execute("DELETE FROM mind_embeddings", []).unwrap();
    drop(conn);

    let before = embedding_stats_json(&root).unwrap();
    assert_eq!(before["total_nodes"], json!(3));
    assert_eq!(before["embedded_nodes"], json!(0));

    assert_eq!(reindex_embeddings(&root).unwrap(), 3);
    let after = embedding_stats_json(&root).unwrap();
    assert_eq!(after["total_nodes"], json!(3));
    assert_eq!(
        after["embedded_nodes"], json!(3),
        "reindex 必须回填到 100% 覆盖"
    );
    assert!(
        after["model"].as_str().is_some_and(|model| !model.is_empty()),
        "统计必须报告模型"
    );
    assert!(after["dim"].as_i64().is_some_and(|dim| dim > 0));
    assert!(after["backend"].as_str().is_some_and(|name| !name.is_empty()));

    // 模型过期的行也必须重编。
    let conn = open(&root).unwrap();
    conn.execute(
        "UPDATE mind_embeddings SET model = 'legacy-model' WHERE node_id = 'r1'",
        [],
    )
    .unwrap();
    drop(conn);
    assert_eq!(reindex_embeddings(&root).unwrap(), 1);
    let after = embedding_stats_json(&root).unwrap();
    assert_eq!(after["embedded_nodes"], json!(3));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn hybrid_retrieval_enforces_contradiction_cutoff_and_ltc_decay() {
    let root = temp_root("hybrid-invariants");
    let now = 1_800_000_000_000i64;
    // 向量-only 种子：`记忆检索` 与它没有 3-gram / LIKE 子串重合。
    upsert_node(
        &root,
        &node("ai:seed", "semantic", "ai", "长期记忆", "记忆与召回机制"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("ai:fresh", "semantic", "ai", "部署入口", "仍然有效的部署入口"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("ai:stale", "semantic", "ai", "部署入口", "已经过期的部署入口"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("ai:denied", "semantic", "ai", "部署入口", "被证伪的部署入口"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("ai:witness", "semantic", "ai", "新事实", "反驳旧的部署入口"),
    )
    .unwrap();

    let mut fresh = edge("e-fresh", "ai:seed", "ai:fresh", "derived_from");
    fresh.updated_ms = Some(now);
    upsert_edge(&root, &fresh).unwrap();
    let mut stale = edge("e-stale", "ai:seed", "ai:stale", "derived_from");
    stale.updated_ms = Some(now - 100 * 3_600_000);
    stale.tau_hours = 1.0;
    upsert_edge(&root, &stale).unwrap();
    let mut denied = edge("e-denied", "ai:seed", "ai:denied", "derived_from");
    denied.updated_ms = Some(now);
    upsert_edge(&root, &denied).unwrap();
    let mut contradict = edge("e-contradict", "ai:witness", "ai:denied", "contradicts");
    contradict.updated_ms = Some(now);
    upsert_edge(&root, &contradict).unwrap();

    let mut q = query("记忆检索", "ai");
    q.now_ms = Some(now);
    q.limit = 4;
    let recall = retrieve(&root, &q).unwrap();
    assert_eq!(recall.retrieval_mode, "hybrid_rrf");
    let mut all = ids(&recall.primary_nodes);
    all.extend(ids(&recall.linked_nodes));
    assert!(all.contains(&"ai:seed".to_string()));
    assert!(all.contains(&"ai:fresh".to_string()), "新鲜边必须存活");
    assert!(
        !all.contains(&"ai:stale".to_string()),
        "LTC 衰减低于 0.05 的边必须截断"
    );
    assert!(
        !all.contains(&"ai:denied".to_string()),
        "活跃 contradicts 边必须截断节点"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// ── VP-10：连续惊喜度 + 结构化提案 ─────────────────────────────

/// 连续打分：新颖度单调、分数各不相同，且不再只落在旧的 4 档。
#[test]
fn continuous_surprise_has_variance_and_no_four_tier_lock() {
    let facts = SessionFacts {
        used_tools: vec!["Read".to_string(), "Edit".to_string(), "Grep".to_string()],
        applied_skills: vec!["release".to_string()],
        failed_and_recovered: true,
        user_correction: true,
        ..SessionFacts::default()
    };
    let scores: Vec<f64> = (0..=10)
        .map(|step| facts.surprise(step as f64 / 10.0))
        .collect();
    for pair in scores.windows(2) {
        assert!(pair[1] > pair[0], "新颖度提高时分数必须严格提高: {scores:?}");
    }
    let distinct: BTreeSet<String> =
        scores.iter().map(|score| format!("{score:.6}")).collect();
    assert_eq!(distinct.len(), scores.len(), "每个新颖度都必须给出不同分数");
    let old_tiers = [0.30, 0.50, 0.70, 0.85];
    let outside = scores
        .iter()
        .filter(|score| !old_tiers.iter().any(|tier| (**score - tier).abs() < 1e-9))
        .count();
    assert!(outside >= 5, "不能只落在旧的 4 档: {scores:?}");

    let plain = SessionFacts::default();
    assert!(
        facts.surprise(0.8) > plain.surprise(0.8),
        "纠正 / 恢复 / 多样性必须加权"
    );
    let one_tool = SessionFacts {
        used_tools: vec!["Read".to_string()],
        ..SessionFacts::default()
    };
    let two_tools = SessionFacts {
        used_tools: vec!["Read".to_string(), "Edit".to_string()],
        ..SessionFacts::default()
    };
    assert!(
        two_tools.surprise(0.5) > one_tool.surprise(0.5),
        "工具多样性必须连续加分"
    );
}

/// 语义新颖度：相似文本低、部分重叠居中、无关文本高，且能排除自身。
#[test]
fn semantic_novelty_is_continuous_against_existing_nodes() {
    let root = temp_root("novelty");
    upsert_node(
        &root,
        &node(
            "n1",
            "semantic",
            "ai",
            "发布流程",
            "发布前先跑完整测试并检查构建产物",
        ),
    )
    .unwrap();
    let conn = open(&root).unwrap();
    let same = semantic_novelty(
        &conn,
        "发布流程：发布前先跑完整测试并检查构建产物",
        "ep:x",
    )
    .unwrap();
    let partial = semantic_novelty(&conn, "发布流程：发布前先跑测试", "ep:x").unwrap();
    let fresh = semantic_novelty(&conn, "桌宠喂食时间记录", "ep:x").unwrap();
    assert!(same < 0.2, "几乎相同的文本必须高度相似: {same}");
    assert!(
        same < partial && partial < fresh,
        "新颖度必须连续: {same} / {partial} / {fresh}"
    );
    assert!(fresh > 0.9, "无关文本必须高新颖: {fresh}");
    let self_excluded = semantic_novelty(
        &conn,
        "发布流程：发布前先跑完整测试并检查构建产物",
        "n1",
    )
    .unwrap();
    assert!(self_excluded > same, "同一 id 必须从对比里排除");
    let _ = std::fs::remove_dir_all(&root);
}

/// 结构化提案：before / after / source 分离，after 不截断、不含原始提示词。
#[test]
fn structured_proposal_fields_keep_before_after_and_source_separate() {
    let root = temp_root("proposal-structured");
    let long_summary = format!(
        "已修复发布脚本并跑通测试。{}",
        "补充：先复现再修改，最后跑完整回归。".repeat(20)
    );
    let session = json!({
        "id": "sess-structured",
        "title": "修复发布脚本",
        "workspace": "D:\\work\\lunac",
        "steps": [
            {"kind": "user", "text": "不对，发布脚本失败了，重来一次"},
            {"kind": "toolUse", "name": "Read", "detail": "{\"path\":\"a.ps1\"}"},
            {"kind": "toolResult", "text": "error: not found"},
            {"kind": "toolUse", "name": "Edit", "detail": "{\"path\":\"a.ps1\"}"},
            {"kind": "toolUse", "name": "Skill", "detail": "{\"skill\":\"release\"}"},
            {"kind": "toolResult", "text": "ok"},
            {"kind": "assistant", "text": long_summary}
        ],
        "messages": []
    });
    consolidate_session_snapshot(&root, &session).unwrap();
    let proposals = list_proposals(&root, "pending").unwrap();
    let proposal = &proposals.as_array().unwrap()[0];
    assert_eq!(
        proposal["targetPath"],
        json!("mind://global/procedure/skill:release")
    );
    assert!(proposal["beforeText"]
        .as_str()
        .unwrap()
        .contains("release"));
    let after = proposal["afterText"].as_str().unwrap();
    assert!(after.contains("反模式"), "纠正必须抽出反模式规则: {after}");
    assert!(after.chars().count() > 320, "after_text 不能被 320 截断");
    assert!(!after.contains("重来一次"), "原始用户提示词不能进 after_text");
    assert!(!after.contains("不对"), "原始用户提示词不能进 after_text");
    let source = proposal["sourceExcerpt"].as_str().unwrap();
    assert!(
        source.contains("重来一次"),
        "原始提示词只进 source_excerpt: {source}"
    );
    assert!(proposal["rationale"]
        .as_str()
        .unwrap()
        .contains("语义新颖度"));
    let novelty = proposal["novelty"].as_f64().unwrap();
    assert!((0.0..=1.0).contains(&novelty));

    // 微调采纳：编辑后的正文写回 after_text 并晋升为活跃节点。
    let id = proposal["id"].as_str().unwrap();
    let reviewed =
        review_proposal(&root, id, true, Some("规则：微调后的发布流程")).unwrap();
    assert_eq!(reviewed["status"], json!("approved"));
    let conn = open(&root).unwrap();
    let promoted = load_node(&conn, id).unwrap().unwrap();
    assert_eq!(promoted.body, "规则：微调后的发布流程");
    drop(conn);
    let stored = list_proposals(&root, "approved").unwrap();
    assert_eq!(stored[0]["afterText"], json!("规则：微调后的发布流程"));
    let _ = std::fs::remove_dir_all(&root);
}

/// 多轮技术问答 + 工具调用（无纠正、无失败）必须稳定越过闸门，产出中文可执行建议。
#[test]
fn substantive_multi_turn_session_crosses_the_gate() {
    let root = temp_root("distill-multi-turn");
    let session = json!({
        "id": "sess-multi",
        "title": "排查表格排序错位",
        "workspace": "D:\\work\\lunac",
        "steps": [
            {"kind": "user", "text": "设置页的提案列表排序错位了，帮我看看哪里的问题"},
            {"kind": "toolUse", "name": "Grep", "detail": "{\"pattern\":\"pendingProposals\"}"},
            {"kind": "toolResult", "text": "MindGraphPane.tsx:133"},
            {"kind": "toolUse", "name": "Read", "detail": "{\"path\":\"MindGraphPane.tsx\"}"},
            {"kind": "user", "text": "把待审提案的统计口径统一到后端返回的数字上"},
            {"kind": "toolUse", "name": "Edit", "detail": "{\"path\":\"MindGraphPane.tsx\"}"},
            {"kind": "toolResult", "text": "ok"},
            {"kind": "assistant", "text": "已把待审提案数量的统计口径统一到后端返回的待审总数，前端不再自行推算。"}
        ],
        "messages": []
    });
    let report = consolidate_session_snapshot(&root, &session).unwrap();
    let surprise = load_node(&open(&root).unwrap(), "ep:sess-multi")
        .unwrap()
        .unwrap()
        .surprise;
    assert!(
        report.gated,
        "多轮技术问答 + 工具调用必须越过闸门（实际惊喜度 {surprise:.3}）"
    );
    let proposal_id = report.proposal_id.expect("越闸必须有 pending 建议");
    let proposals = list_proposals(&root, "pending").unwrap();
    let proposal = &proposals.as_array().unwrap()[0];
    assert_eq!(proposal["id"], json!(proposal_id));
    assert!(
        proposal["afterText"]
            .as_str()
            .unwrap_or("")
            .chars()
            .any(is_cjk),
        "建议正文必须是中文可执行文本：{}",
        proposal["afterText"]
    );
    // 慢循环只新增 episode + 工具能力节点，绝不改活跃人格 / 技能。
    assert_eq!(stats(&root).unwrap()["nodes"], json!(4));
    let _ = std::fs::remove_dir_all(&root);
}

/// 单轮寒暄即使语义新鲜也不产生待审建议，避免噪声。
#[test]
fn trivial_single_turn_session_never_generates_a_proposal() {
    let root = temp_root("distill-trivial");
    let session = json!({
        "id": "sess-hi",
        "title": "打招呼",
        "steps": [
            {"kind": "user", "text": "在吗"},
            {"kind": "assistant", "text": "在的，有什么可以帮你？"}
        ],
        "messages": []
    });
    let report = consolidate_session_snapshot(&root, &session).unwrap();
    assert!(!report.gated, "单轮寒暄不得越过闸门");
    assert!(report.proposal_id.is_none());
    assert_eq!(stats(&root).unwrap()["pendingProposals"], json!(0));
    let _ = std::fs::remove_dir_all(&root);
}

/// 一键提炼：扫描 `chat.db` 近期会话，产出 pending 建议；重复调用幂等。
#[test]
fn distill_recent_sessions_is_idempotent() {
    let root = temp_root("distill-recent");
    // 两条主题完全不同的实质会话（相同主题会被语义新颖度去重，那正是预期行为）。
    let sessions = [
        json!({
            "id": "sess-0",
            "title": "修复发布脚本",
            "workspace": "D:\\work\\lunac",
            "createdAt": 1,
            "updatedAt": 10,
            "steps": [
                {"kind": "user", "text": "发布脚本失败了，重来一次"},
                {"kind": "toolUse", "name": "Read", "detail": "{}"},
                {"kind": "toolResult", "text": "error: not found"},
                {"kind": "toolUse", "name": "Edit", "detail": "{}"},
                {"kind": "toolResult", "text": "ok"},
                {"kind": "assistant", "text": "已修复发布脚本并跑通测试"}
            ],
            "messages": []
        }),
        json!({
            "id": "sess-1",
            "title": "排查登录超时",
            "workspace": "D:\\work\\lunac",
            "createdAt": 1,
            "updatedAt": 11,
            "steps": [
                {"kind": "user", "text": "登录接口超时了，应该改成指数退避"},
                {"kind": "toolUse", "name": "Grep", "detail": "{}"},
                {"kind": "toolResult", "text": "error: timeout"},
                {"kind": "toolUse", "name": "Write", "detail": "{}"},
                {"kind": "toolResult", "text": "ok"},
                {"kind": "assistant", "text": "已把重试改成指数退避并补上日志"}
            ],
            "messages": []
        }),
    ];
    for session in &sessions {
        crate::chat_history::upsert(&root, session).unwrap();
    }
    let first = distill_recent_sessions(&root, 10).unwrap();
    assert_eq!(first.sessions_scanned, 2);
    assert_eq!(first.proposals_created, 2, "两条会话各产生一条建议");
    assert_eq!(first.pending_total, 2);

    let second = distill_recent_sessions(&root, 10).unwrap();
    assert_eq!(second.sessions_scanned, 2);
    assert_eq!(second.proposals_created, 0, "重复提炼不得新增建议");
    assert_eq!(second.pending_total, 2, "待审总数也不变");

    // 限条数只扫最近的 N 条；0 = 默认 10 条。
    assert_eq!(distill_recent_sessions(&root, 1).unwrap().sessions_scanned, 1);
    assert_eq!(distill_recent_sessions(&root, 0).unwrap().sessions_scanned, 2);
    let _ = std::fs::remove_dir_all(&root);
}

/// 真删除：`delete_proposal_json` 物理删行后列表查不到，再次提炼也不会复活同一句垃圾。
#[test]
fn delete_proposal_json_physically_deletes_and_never_resurrects() {
    let root = temp_root("proposal-delete");
    let session = json!({
        "id": "sess-delete",
        "title": "修复发布脚本",
        "workspace": "D:\\work\\lunac",
        "createdAt": 1,
        "updatedAt": 10,
        "steps": [
            {"kind": "user", "text": "发布脚本失败了，重来一次"},
            {"kind": "toolUse", "name": "Read", "detail": "{}"},
            {"kind": "toolResult", "text": "error: not found"},
            {"kind": "toolUse", "name": "Edit", "detail": "{}"},
            {"kind": "toolResult", "text": "ok"},
            {"kind": "assistant", "text": "已修复发布脚本并跑通测试"}
        ],
        "messages": []
    });
    crate::chat_history::upsert(&root, &session).unwrap();
    distill_recent_sessions(&root, 10).unwrap();
    let proposals = list_proposals(&root, "all").unwrap();
    let id = proposals.as_array().unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(pending_proposal_count(&root).unwrap(), 1);

    let deleted: Value = serde_json::from_str(&delete_proposal_json(&root, &id)).unwrap();
    assert_eq!(deleted["ok"], json!(true));
    assert_eq!(deleted["deleted"], json!(true));
    assert_eq!(deleted["id"], json!(id));
    assert!(
        list_proposals(&root, "all")
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty(),
        "真删除后列表必须查不到"
    );

    // 再次提炼：同一句垃圾提案进了指纹黑名单，不得复活。
    let again = distill_recent_sessions(&root, 10).unwrap();
    assert_eq!(again.pending_total, 0, "已删提案不得被重新写回来");
    assert!(list_proposals(&root, "all")
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());

    // 不存在的 id：明确失败，不静默成功。
    let missing: Value = serde_json::from_str(&delete_proposal_json(&root, "prop:nope")).unwrap();
    assert_eq!(missing["ok"], json!(false));
    let _ = std::fs::remove_dir_all(&root);
}

/// 记忆候选蒸馏事实进入提案：crisp bullet 取代整段 final_summary，且去重。
#[test]
fn consolidate_session_snapshot_prefers_distilled_facts_in_after_text() {
    let root = temp_root("session-distilled");
    let long_summary = format!(
        "这是一段很长的最终总结，不应该整段倒进提案。{}",
        "补充说明：继续复述上下文。".repeat(20)
    );
    let session = json!({
        "id": "sess-distill",
        "title": "发布脚本",
        "workspace": "D:\\work\\lunac",
        "distilledFacts": [
            "提交前必须跑完整回归。",
            {"text": "绝不修改 config/ai.json。"},
            "提交前必须跑完整回归。"
        ],
        "steps": [
            {"kind": "user", "text": "发布脚本失败了，重来一次"},
            {"kind": "toolUse", "name": "Read", "detail": "{\"path\":\"a.ps1\"}"},
            {"kind": "toolResult", "text": "error: not found"},
            {"kind": "toolUse", "name": "Edit", "detail": "{\"path\":\"a.ps1\"}"},
            {"kind": "toolResult", "text": "ok"},
            {"kind": "assistant", "text": long_summary}
        ],
        "messages": []
    });
    consolidate_session_snapshot(&root, &session).unwrap();
    let proposals = list_proposals(&root, "pending").unwrap();
    let proposal = &proposals.as_array().unwrap()[0];
    let after = proposal["afterText"].as_str().unwrap();
    assert!(after.contains("- 提交前必须跑完整回归。"), "{after}");
    assert!(after.contains("- 绝不修改 config/ai.json。"), "{after}");
    assert!(
        !after.contains("这是一段很长的最终总结"),
        "有蒸馏事实时不得再倒 final_summary：{after}"
    );
    assert_eq!(
        after.matches("提交前必须跑完整回归").count(),
        1,
        "重复事实必须去重：{after}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// 离线兜底必须是**短规则 bullet**（<= 3 条、每条 <= 120 字符），而不是多段散文。
#[test]
fn proposal_after_text_offline_fallback_is_short_bullets() {
    let facts = SessionFacts {
        user_prompts: vec![format!(
            "目标：修复发布脚本。先复现问题，再修改路径拼接。最后跑完整回归。\
                 注意缓存前缀，不要每轮都改历史。{}",
            "补充：继续解释背景。".repeat(40)
        )],
        ..SessionFacts::default()
    };
    let after = facts.proposal_after_text();
    let lines: Vec<&str> = after.lines().collect();
    assert!(!lines.is_empty());
    assert!(lines.len() <= 3, "兜底最多 3 条 bullet：{after}");
    for line in lines {
        assert!(line.starts_with("- "), "每行都必须是 bullet：{line}");
        assert!(
            line.chars().count() <= 122,
            "bullet 必须短：{} 字符",
            line.chars().count()
        );
    }
}

/// 旧库迁移：原地 ALTER TABLE 补列，老行保留、默认值可读、重复打开幂等。
#[test]
fn proposal_schema_migrates_legacy_rows_in_place() {
    let root = temp_root("proposal-migrate");
    let path = crate::library::db_path(&root);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE mind_proposals (
                    id TEXT PRIMARY KEY, kind TEXT NOT NULL, scope TEXT NOT NULL,
                    title TEXT NOT NULL, body TEXT NOT NULL,
                    source_episode_id TEXT NOT NULL, surprise REAL NOT NULL,
                    status TEXT NOT NULL, created_ms INTEGER NOT NULL);
                 INSERT INTO mind_proposals
                    (id, kind, scope, title, body, source_episode_id, surprise, status, created_ms)
                 VALUES ('prop:legacy', 'semantic', 'ai', '旧提案', '旧正文', 'ep:old', 0.8, 'pending', 1);",
        )
        .unwrap();
    }
    // 第一次打开补齐列，第二次打开必须幂等（不能重复 ALTER）。
    let _ = open(&root).unwrap();
    let conn = open(&root).unwrap();
    let columns: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(mind_proposals)").unwrap();
        let rows = stmt.query_map([], |row| row.get::<_, String>(1)).unwrap();
        rows.flatten().collect()
    };
    for column in [
        "target_path",
        "before_text",
        "after_text",
        "rationale",
        "source_excerpt",
        "novelty",
    ] {
        assert!(
            columns.iter().any(|name| name == column),
            "缺少迁移列 {column}"
        );
    }
    drop(conn);
    let proposals = list_proposals(&root, "pending").unwrap();
    let legacy = &proposals.as_array().unwrap()[0];
    assert_eq!(legacy["id"], json!("prop:legacy"));
    assert_eq!(legacy["afterText"], json!(""));
    assert_eq!(legacy["targetPath"], json!(""));
    assert_eq!(legacy["novelty"], json!(0.0));
    let _ = std::fs::remove_dir_all(&root);
}
