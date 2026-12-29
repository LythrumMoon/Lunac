//! `mind_graph` 单测（前半）：结构卡、四条硬边界、慢循环与提案闸。

use std::path::PathBuf;

use serde_json::{json, Value};

use super::*;

pub(super) fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lunac-mind-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp root");
    dir
}

pub(super) fn node(id: &str, kind: &str, scope: &str, title: &str, body: &str) -> NodeInput {
    NodeInput::new(id, kind, scope, title, body)
}

pub(super) fn edge(id: &str, src: &str, dst: &str, kind: &str) -> EdgeInput {
    EdgeInput::new(id, src, dst, kind)
}

pub(super) fn ids(nodes: &[MindNode]) -> Vec<String> {
    nodes.iter().map(|node| node.id.clone()).collect()
}

// ── CMD-129C：大文件结构索引卡 ─────────────────────────────────

pub(super) const RUST_SAMPLE: &str = "\
use std::path::Path;

pub const LIMIT: usize = 8;

pub struct PetHost {
    handle: u32,
}

impl PetHost {
    fn inner_impl_detail(&self) -> u32 {
        // 缩进行：不是顶层锚点
        0
    }
}

impl Default for PetHost {
    fn default() -> Self {
        Self { handle: 0 }
    }
}

pub fn spawn(path: &Path) -> Result<(), String> {
    let _ = path;
    Ok(())
}

fn private_helper() {}

mod inner;
";

/// Rust 顶层锚点：抓 `struct` / `impl` / `fn` / `mod`，且**缩进行不算**。
#[test]
fn rust_anchors_are_top_level_only() {
    let anchors = extract_file_anchors("src/pet.rs", RUST_SAMPLE);
    let names: Vec<&str> = anchors.iter().map(|a| a.name.as_str()).collect();
    assert!(names.contains(&"PetHost"), "struct 与 impl 都要抓");
    assert!(names.contains(&"spawn"));
    assert!(names.contains(&"private_helper"));
    assert!(names.contains(&"inner"));
    assert!(
        !names.contains(&"inner_impl_detail"),
        "缩进的方法不是顶层锚点"
    );
    assert!(!names.contains(&"default"), "trait impl 里的 fn 也不算");
    // 行号从 1 起，且指向声明所在行。
    let spawn = anchors.iter().find(|a| a.name == "spawn").unwrap();
    assert_eq!(
        RUST_SAMPLE.lines().nth(spawn.line - 1).unwrap().trim(),
        "pub fn spawn(path: &Path) -> Result<(), String> {"
    );
}

/// Dart 顶层锚点：`class` / `mixin` / `enum`。
#[test]
fn dart_anchors_cover_classes_and_mixins() {
    let src = "\
import 'package:flutter/material.dart';

class ChatPanel extends StatefulWidget {
  Widget build(BuildContext context) => const SizedBox();
}

mixin KeepAliveMixin {}

enum ChatTrack { direct, orchestrated }
";
    let anchors = extract_file_anchors("lib/search/chat_panel.dart", src);
    let names: Vec<&str> = anchors.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, vec!["ChatPanel", "KeepAliveMixin", "ChatTrack"]);
    assert!(!names.contains(&"build"), "缩进的成员方法不算");
}

/// 卡片有硬上限：`<= 25` 行 / `<= 1200` 字符，且同输入恒同输出。
#[test]
fn structure_card_is_capped_and_deterministic() {
    let mut big = String::new();
    for i in 0..80 {
        big.push_str(&format!("pub fn handler_{i}() {{}}\n"));
    }
    let card = build_file_structure_card("src/big.rs", &big);
    assert!(card.lines().count() <= FILE_CARD_MAX_LINES, "行数必须 <= 25");
    assert!(
        card.chars().count() <= FILE_CARD_MAX_CHARS,
        "字符数必须 <= 1200"
    );
    assert_eq!(card, build_file_structure_card("src/big.rs", &big), "确定性");
    assert!(card.starts_with("[结构] src/big.rs"), "首行带完整相对路径");
    assert!(card.contains("80 个顶层锚点"));
    assert!(card.contains("未列出"), "截断时要说明还有多少没列");
}

/// 非 `.rs` / `.dart` 文件既不建锚点也不建卡（不污染认知库）。
#[test]
fn non_source_files_yield_no_anchors() {
    assert!(extract_file_anchors("README.md", "# Title\nfn nope\n").is_empty());
    let card = build_file_structure_card("README.md", "# Title\n");
    assert!(card.contains("0 个顶层锚点"));
}

/// 门槛判据：大文件或反复读才值得建卡。
#[test]
fn structure_card_thresholds_match_the_spec() {
    assert!(!should_index_file_card(FILE_CARD_MIN_LINES - 1, 1));
    assert!(should_index_file_card(FILE_CARD_MIN_LINES, 0));
    assert!(!should_index_file_card(10, FILE_CARD_REPEAT_READS - 1));
    assert!(should_index_file_card(10, FILE_CARD_REPEAT_READS));
}

/// 入库：`mtime_ms` 未变 ⇒ 零写入；变了 ⇒ 原地刷新；作用域互不串。
#[test]
fn structure_card_upsert_refreshes_on_mtime_change_and_keeps_scopes_apart() {
    let root = temp_root("fmap");
    let conn = open(&root).unwrap();
    let card_a = build_file_structure_card("src/pet.rs", RUST_SAMPLE);
    // 第一次：建卡。
    assert!(
        upsert_file_structure_card(&conn, "project:aaa", "src/pet.rs", 100, &card_a).unwrap()
    );
    // 同一个 mtime：不写盘。
    assert!(
        !upsert_file_structure_card(&conn, "project:aaa", "src/pet.rs", 100, &card_a).unwrap()
    );

    let id = file_card_id("project:aaa", "src/pet.rs");
    assert!(id.starts_with("fmap:"));
    let stored = load_node(&conn, &id).unwrap().expect("卡片节点应存在");
    assert_eq!(stored.kind, "semantic");
    assert_eq!(stored.effect_class, "read_only");
    assert_eq!(stored.scope, "project:aaa");
    assert!(stored.body.contains("个顶层锚点"));
    assert!(stored.title.contains("pet.rs"), "标题要带文件名，便于命中");

    // mtime 变了 ⇒ 刷新正文。
    let card_b = build_file_structure_card(
        "src/pet.rs",
        &format!("{RUST_SAMPLE}\npub fn added_later() {{}}\n"),
    );
    assert!(
        upsert_file_structure_card(&conn, "project:aaa", "src/pet.rs", 200, &card_b).unwrap()
    );
    let refreshed = load_node(&conn, &id).unwrap().expect("刷新后仍在");
    assert!(refreshed.body.contains("added_later"));

    // 另一个 project 作用域：同样路径 ⇒ 不同 id，互不覆盖。
    let id_b = file_card_id("project:bbb", "src/pet.rs");
    assert_ne!(id, id_b, "作用域必须进 id，避免跨项目串卡");
    assert!(
        upsert_file_structure_card(&conn, "project:bbb", "src/pet.rs", 100, &card_a).unwrap()
    );
    assert_eq!(load_node(&conn, &id_b).unwrap().unwrap().scope, "project:bbb");
    assert_eq!(
        load_node(&conn, &id).unwrap().unwrap().scope,
        "project:aaa",
        "旧作用域的卡不能被改"
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// 非法入参（未知作用域 / 空路径 / 空卡）一律报错，不写半条记录。
#[test]
fn structure_card_upsert_rejects_bad_input() {
    let root = temp_root("fmap-bad");
    let conn = open(&root).unwrap();
    assert!(upsert_file_structure_card(&conn, "nope", "src/a.rs", 1, "[结构] x").is_err());
    assert!(upsert_file_structure_card(&conn, "ai", "  ", 1, "[结构] x").is_err());
    assert!(upsert_file_structure_card(&conn, "ai", "src/a.rs", 1, "  ").is_err());
    let _ = std::fs::remove_dir_all(&root);
}

/// 提到目录 / 模块名的查询能召回对应的结构卡。
///
/// 刻意只铺 40 张卡、且**不**在这里复核 30ms 延迟门槛：
///   · 门槛由既有的 `retrieval_latency_stays_under_30ms_on_200_nodes_400_edges` 守
///     （CMD-129C 要求「门槛保留」，不是「再造一条」）；
///   · 墙钟断言对并行负载极敏感 —— 本条若也铺 200 张卡 + 200 次向量化，会和那条
///     抢 CPU 把它拖挂（2026-12-06 实测：本条加上去之后那条就开始偶发失败）。
#[test]
fn structure_cards_are_retrievable_by_module_name() {
    let root = temp_root("fmap-recall");
    let conn = open(&root).unwrap();
    for i in 0..40 {
        let path = format!("src/module_{i}/handler.rs");
        let card = build_file_structure_card(
            &path,
            &format!("impl Handler{i} {{\n}}\npub fn run{i}() {{}}\n"),
        );
        upsert_file_structure_card(&conn, "ai", &path, 1_000 + i as i64, &card).unwrap();
    }
    drop(conn);

    // 查询用**完整相对路径**，命中的就是「提到这个文件」这一个真实场景。
    // 序号必须落在 0..40 里 —— 写成 42 时那张卡根本不存在，断言失败的是测试自己。
    let mut q = query("src/module_37/handler.rs", "ai");
    q.limit = 16;
    let recall = retrieve(&root, &q).unwrap();
    assert!(
        recall
            .primary_nodes
            .iter()
            .any(|node| node.id.starts_with("fmap:")
                && (node.body.contains("module_37") || node.title.contains("module_37"))),
        "提到目录/模块名要能召回对应的结构卡；实际召回 {:?}（mode={}）",
        recall
            .primary_nodes
            .iter()
            .map(|n| (n.id.clone(), n.title.clone()))
            .collect::<Vec<_>>(),
        recall.retrieval_mode
    );
    let _ = std::fs::remove_dir_all(&root);
}

pub(super) fn query(text: &str, scope: &str) -> MindQuery {
    MindQuery {
        text: text.to_string(),
        scope: scope.to_string(),
        ..MindQuery::default()
    }
}

#[test]
fn mind_schema_coexists_with_library_tables() {
    let root = temp_root("coexist");
    // library.rs 先按自己的口径写一份会话索引。
    let session = json!({
        "id": "s1",
        "title": "设置窗口拖动",
        "createdAt": 1_700_000_000_000u64,
        "updatedAt": 1_700_000_000_000u64,
        "messages": [{"role": "user", "content": "标题栏拖不动"}],
        "steps": [{"kind": "user", "text": "标题栏拖不动"}],
    });
    crate::library::index_session(&root, &session).unwrap();
    let before = crate::library::stats(&root).unwrap();
    assert!(before.entries > 0);

    upsert_node(
        &root,
        &node("sem:1", "semantic", "ai", "拖拽修复", "设置面板拖拽层要单独包一层"),
    )
    .unwrap();
    assert_eq!(stats(&root).unwrap()["nodes"], json!(1));

    // 认知库写入后 library 的四层索引不受影响。
    let after = crate::library::stats(&root).unwrap();
    assert_eq!(before.entries, after.entries);
    assert_eq!(after.sessions, 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn typed_edge_whitelist_rejects_related_to() {
    let root = temp_root("whitelist");
    upsert_node(&root, &node("a", "semantic", "ai", "A", "alpha")).unwrap();
    upsert_node(&root, &node("b", "semantic", "ai", "B", "beta")).unwrap();
    let mut bad = edge("e1", "a", "b", "related_to");
    assert!(upsert_edge(&root, &bad).is_err(), "related_to 必须被拒绝");
    bad.kind = "USED_TOOL".to_string();
    assert!(upsert_edge(&root, &bad).is_err(), "边类型大小写也必须严格");
    bad.kind = "used_tool".to_string();
    assert!(upsert_edge(&root, &bad).is_ok());
    assert_eq!(stats(&root).unwrap()["edges"], json!(1));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn scope_firewall_ai_never_reads_pet() {
    let root = temp_root("ai-pet");
    upsert_node(
        &root,
        &node("ai:1", "semantic", "ai", "缓存策略", "ai 侧缓存策略说明"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("pet:1", "semantic", "pet", "缓存策略", "pet 侧缓存策略说明"),
    )
    .unwrap();
    let recall = retrieve(&root, &query("缓存策略", "ai")).unwrap();
    let all = ids(&recall.primary_nodes);
    assert!(all.contains(&"ai:1".to_string()));
    assert!(!all.contains(&"pet:1".to_string()), "ai 绝不能读到 pet");
    let pet = retrieve(&root, &query("缓存策略", "pet")).unwrap();
    assert!(ids(&pet.primary_nodes).contains(&"pet:1".to_string()));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn scope_firewall_pet_never_reads_ai_or_project() {
    let root = temp_root("pet-ai");
    upsert_node(
        &root,
        &node("pet:1", "semantic", "pet", "喂食习惯", "桌宠喂食习惯记录"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("ai:1", "semantic", "ai", "喂食习惯", "ai 侧喂食习惯记录"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node(
            "proj:a:1",
            "semantic",
            "project:A",
            "喂食习惯",
            "项目 A 的喂食习惯记录",
        ),
    )
    .unwrap();
    let recall = retrieve(&root, &query("喂食习惯", "pet")).unwrap();
    let all = ids(&recall.primary_nodes);
    assert!(all.contains(&"pet:1".to_string()));
    assert!(!all
        .iter()
        .any(|id| id.starts_with("ai:") || id.starts_with("proj:")));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn scope_firewall_project_isolation() {
    let root = temp_root("project");
    upsert_node(
        &root,
        &node("proj:a:1", "semantic", "project:A", "构建流程", "项目 A 构建流程"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("proj:b:1", "semantic", "project:B", "构建流程", "项目 B 构建流程"),
    )
    .unwrap();

    let mut qa = query("构建流程", "project:A");
    qa.project = Some("A".to_string());
    let recall = retrieve(&root, &qa).unwrap();
    let all = ids(&recall.primary_nodes);
    assert!(all.contains(&"proj:a:1".to_string()));
    assert!(
        !all.contains(&"proj:b:1".to_string()),
        "project:A 绝不能泄进 project:B"
    );

    // ai 只有显式带上 project 才看得到对应项目。
    let mut ai = query("构建流程", "ai");
    let without = ids(&retrieve(&root, &ai).unwrap().primary_nodes);
    assert!(!without.contains(&"proj:a:1".to_string()));
    ai.project = Some("A".to_string());
    let with = ids(&retrieve(&root, &ai).unwrap().primary_nodes);
    assert!(with.contains(&"proj:a:1".to_string()));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn privilege_monotonicity_intersects_allowed_tools() {
    let root = temp_root("privilege");
    upsert_node(
        &root,
        &node("proc:1", "procedure", "ai", "发布流程", "发布之前先跑测试"),
    )
    .unwrap();
    let mut tool = node("cap:edit", "capability", "ai", "Edit", "编辑文件");
    tool.effect_class = "reversible_write".to_string();
    upsert_node(&root, &tool).unwrap();
    upsert_edge(&root, &edge("e1", "proc:1", "cap:edit", "used_tool")).unwrap();

    let denied = retrieve(&root, &query("发布流程", "ai")).unwrap();
    assert!(
        !ids(&denied.linked_nodes).contains(&"cap:edit".to_string()),
        "allowed_tools 为空时不能借边拿到 Capability"
    );
    let mut allowed = query("发布流程", "ai");
    allowed.allowed_tools = vec!["Edit".to_string()];
    let recall = retrieve(&root, &allowed).unwrap();
    assert!(ids(&recall.linked_nodes).contains(&"cap:edit".to_string()));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ltc_decay_keeps_fresh_edges_and_cuts_stale_ones() {
    let root = temp_root("decay");
    upsert_node(&root, &node("src", "semantic", "ai", "入口", "检索入口")).unwrap();
    upsert_node(
        &root,
        &node("fresh", "semantic", "ai", "新鲜事实", "仍然有效的旧结论"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("stale", "semantic", "ai", "过期事实", "已经过期的旧结论"),
    )
    .unwrap();
    let now = 1_800_000_000_000i64;
    let mut fresh = edge("e-fresh", "src", "fresh", "derived_from");
    fresh.updated_ms = Some(now - 60_000);
    fresh.tau_hours = 1.0;
    upsert_edge(&root, &fresh).unwrap();
    let mut stale = edge("e-stale", "src", "stale", "derived_from");
    stale.updated_ms = Some(now - 100 * 3_600_000);
    stale.tau_hours = 1.0;
    upsert_edge(&root, &stale).unwrap();

    let mut q = query("入口", "ai");
    q.now_ms = Some(now);
    let recall = retrieve(&root, &q).unwrap();
    let linked = ids(&recall.linked_nodes);
    assert!(linked.contains(&"fresh".to_string()), "新鲜边必须存活");
    assert!(
        !linked.contains(&"stale".to_string()),
        "衰减低于 0.05 的边必须截断"
    );

    // 公式本身也钉一下：100 小时 / 1 小时 tau 远低于阈值。
    assert!(decayed_weight(1.0, 1.0, 0, now - 100 * 3_600_000, now) < DECAY_CUTOFF);
}

#[test]
fn contradicts_edge_cuts_traversal() {
    let root = temp_root("contradicts");
    let now = 1_800_000_000_000i64;
    upsert_node(
        &root,
        &node("a", "semantic", "ai", "部署入口", "部署流程旧版本"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("b", "semantic", "ai", "旧部署步骤", "已经作废的部署步骤"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("witness", "semantic", "ai", "新部署步骤", "仍然有效的部署步骤"),
    )
    .unwrap();
    upsert_node(
        &root,
        &node("c", "semantic", "ai", "反驳事实", "旧部署步骤已被证伪"),
    )
    .unwrap();
    let mut e1 = edge("e1", "a", "b", "derived_from");
    e1.updated_ms = Some(now);
    upsert_edge(&root, &e1).unwrap();
    let mut e2 = edge("e2", "a", "witness", "derived_from");
    e2.updated_ms = Some(now);
    upsert_edge(&root, &e2).unwrap();
    let mut e3 = edge("e3", "c", "b", "contradicts");
    e3.updated_ms = Some(now);
    upsert_edge(&root, &e3).unwrap();

    let mut q = query("部署入口", "ai");
    q.now_ms = Some(now);
    let recall = retrieve(&root, &q).unwrap();
    let mut all = ids(&recall.primary_nodes);
    all.extend(ids(&recall.linked_nodes));
    assert!(all.contains(&"witness".to_string()));
    assert!(
        !all.contains(&"b".to_string()),
        "被 contradicts 否定的节点必须截断"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn retrieval_latency_stays_under_30ms_on_200_nodes_400_edges() {
    let root = temp_root("latency");
    let conn = open(&root).unwrap();
    let now = 1_800_000_000_000i64;
    let tx = conn.unchecked_transaction().unwrap();
    for index in 0..200 {
        let mut n = node(
            &format!("n{index:03}"),
            "semantic",
            "ai",
            &format!("节点 {index}"),
            &format!("latency 检索样本 {index} 用于验证单次多跳召回"),
        );
        n.tau_hours = 720.0;
        upsert_node_in(&tx, &n, now).unwrap();
    }
    for index in 0..400 {
        let mut e = edge(
            &format!("e{index:03}"),
            &format!("n{:03}", index % 200),
            &format!("n{:03}", (index * 7 + 3) % 200),
            "derived_from",
        );
        e.updated_ms = Some(now);
        upsert_edge_in(&tx, &e, now).unwrap();
    }
    tx.commit().unwrap();
    drop(conn);

    let mut q = query("latency", "ai");
    q.now_ms = Some(now);
    q.limit = 8;
    // 先跑一次预热（SQLite 语句缓存、页缓存、量化向量读盘都在这一跳完成）。
    let warm = retrieve(&root, &q).unwrap();
    assert!(!warm.primary_nodes.is_empty());
    assert_eq!(
        warm.retrieval_mode, "hybrid_rrf",
        "200 节点 + 400 边的检索必须走混合 RRF"
    );

    // 墙钟门槛取**多轮最小值**：`cargo test` 默认并行跑，其它测试抢 CPU 会让单次
    // 采样抖到几十毫秒 —— 那是调度噪声，不是检索开销。min 才是「这条查询本身要花
    // 多久」的估计量；门槛仍是 30ms，没有放松。
    let best_ms = (0..5)
        .map(|_| retrieve(&root, &q).unwrap().elapsed_ms)
        .fold(f64::INFINITY, f64::min);
    assert!(
        best_ms <= 30.0,
        "单次多跳检索必须 <= 30ms（5 轮取最小值），实际 {:.3}ms",
        best_ms
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn slow_loop_surprise_gate_only_writes_pending_proposals() {
    let root = temp_root("surprise");
    let now = 1_800_000_000_000i64;
    upsert_node(
        &root,
        &node("sem:base", "semantic", "ai", "构建经验", "构建前先跑测试"),
    )
    .unwrap();
    let low = EpisodeInput {
        id: "ep:low".to_string(),
        scope: "ai".to_string(),
        title: "构建经验".to_string(),
        body: "一次普通构建".to_string(),
        surprise: 0.4,
        confidence: 0.7,
        related: vec![RelatedEdge {
            dst_id: "sem:base".to_string(),
            kind: "derived_from".to_string(),
            weight: 1.0,
        }],
        now_ms: Some(now),
    };
    let low_report = consolidate_episode(&root, &low).unwrap();
    assert!(!low_report.gated);
    assert!(low_report.proposal_id.is_none());
    assert_eq!(stats(&root).unwrap()["pendingProposals"], json!(0));

    let high = EpisodeInput {
        id: "ep:high".to_string(),
        scope: "ai".to_string(),
        title: "构建经验".to_string(),
        body: "一次高惊喜构建：新发现".to_string(),
        surprise: SURPRISE_GATE,
        confidence: 0.8,
        related: vec![RelatedEdge {
            dst_id: "sem:base".to_string(),
            kind: "derived_from".to_string(),
            weight: 1.0,
        }],
        now_ms: Some(now),
    };
    let high_report = consolidate_episode(&root, &high).unwrap();
    assert!(high_report.gated, "surprise 恰好到闸门必须触发");
    assert!(high_report.proposal_id.is_some());
    assert!(high_report.reinforced.contains(&"sem:base".to_string()));
    assert_eq!(stats(&root).unwrap()["pendingProposals"], json!(1));
    // 活跃节点没有被静默改写：只有显式 episode / 强化，没有自动 semantic。
    assert_eq!(stats(&root).unwrap()["nodes"], json!(3));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn human_sovereignty_gate_approves_and_rejects() {
    let root = temp_root("human-gate");
    let now = 1_800_000_000_000i64;
    let mut episode = EpisodeInput {
        id: "ep:gate".to_string(),
        scope: "ai".to_string(),
        title: "发布前检查".to_string(),
        body: "发布前必须跑完整测试".to_string(),
        surprise: 0.9,
        confidence: 0.9,
        related: Vec::new(),
        now_ms: Some(now),
    };
    let report = consolidate_episode(&root, &episode).unwrap();
    let proposal_id = report.proposal_id.expect("高惊喜必须生成提案");
    let pending = list_proposals(&root, "pending").unwrap();
    assert_eq!(pending.as_array().map(Vec::len), Some(1));

    let approved = review_proposal(&root, &proposal_id, true, None).unwrap();
    assert_eq!(approved["ok"], json!(true));
    assert_eq!(approved["status"], json!("approved"));
    let promoted = load_node(&open(&root).unwrap(), &proposal_id).unwrap();
    assert!(promoted.is_some_and(|node| node.promoted));
    assert!(
        review_proposal(&root, &proposal_id, true, None).is_err(),
        "重复审批必须失败"
    );

    episode.id = "ep:reject".to_string();
    episode.title = "候选假设".to_string();
    episode.body = "未经证实的假设".to_string();
    let rejected_report = consolidate_episode(&root, &episode).unwrap();
    let rejected_id = rejected_report.proposal_id.unwrap();
    let rejected = review_proposal(&root, &rejected_id, false, None).unwrap();
    assert_eq!(rejected["status"], json!("rejected"));
    assert!(load_node(&open(&root).unwrap(), &rejected_id)
        .unwrap()
        .is_none());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn detach_prefix_is_atomic_and_leaves_no_dangling_edges() {
    let root = temp_root("detach");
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
    upsert_edge(&root, &edge("e1", "pack:a", "keep:1", "derived_from")).unwrap();
    upsert_edge(&root, &edge("e2", "keep:1", "pack:b", "solved_by")).unwrap();
    upsert_edge(&root, &edge("e3", "pack:a", "pack:b", "applied_skill")).unwrap();
    // FTS 索引里也能搜到待摘除节点。
    assert!(!retrieve(&root, &query("插件", "ai"))
        .unwrap()
        .primary_nodes
        .is_empty());

    let report = detach_prefix(&root, "pack:").unwrap();
    assert_eq!(report.nodes_removed, 2);
    assert_eq!(report.edges_removed, 3);
    let conn = open(&root).unwrap();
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
    assert!(load_node(&conn, "keep:1").unwrap().is_some());
    assert!(retrieve(&root, &query("插件", "ai"))
        .unwrap()
        .primary_nodes
        .is_empty());
    assert!(detach_prefix(&root, "pack:").is_ok());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn stats_and_query_json_are_machine_readable() {
    let root = temp_root("json");
    upsert_node(
        &root,
        &node("sem:1", "semantic", "ai", "中文检索", "中文 trigram 检索样本"),
    )
    .unwrap();
    let stats: Value = serde_json::from_str(&stats_json(&root)).unwrap();
    assert_eq!(stats["ok"], json!(true));
    assert_eq!(stats["nodes"], json!(1));
    assert_eq!(stats["edges"], json!(0));
    assert_eq!(stats["pendingProposals"], json!(0));

    let recall = retrieve(&root, &query("中文检索", "ai")).unwrap();
    let value = recall.to_json();
    assert!(value["primary_nodes"]
        .as_array()
        .is_some_and(|items| !items.is_empty()));
    assert!(value["elapsed_ms"].as_f64().is_some());
    let parsed = MindQuery::from_json(r#"{"text":"中文检索","scope":"ai","limit":3}"#).unwrap();
    assert_eq!(parsed.text, "中文检索");
    assert!(MindQuery::from_json("[]").is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn consolidate_session_snapshot_builds_episode_edges_and_pending_proposal() {
    let root = temp_root("session-snapshot");
    // 活跃人格：慢循环绝不允许改写它。
    upsert_node(
        &root,
        &node("persona:keep", "persona", "ai", "稳定人格", "原始人格正文"),
    )
    .unwrap();

    let session = json!({
        "id": "sess-1",
        "title": "修复发布脚本",
        "workspace": "D:\\work\\lunac",
        "steps": [
            {"kind": "user", "text": "发布脚本失败了，重来一次"},
            {"kind": "toolUse", "name": "Read", "detail": "{\"path\":\"a.ps1\"}"},
            {"kind": "toolResult", "text": "error: not found"},
            {"kind": "toolUse", "name": "Edit", "detail": "{\"path\":\"a.ps1\"}"},
            {"kind": "toolUse", "name": "Grep", "detail": "{\"pattern\":\"x\"}"},
            {"kind": "toolUse", "name": "Skill", "detail": "{\"skill\":\"release\"}"},
            {"kind": "toolResult", "text": "ok"},
            {"kind": "assistant", "text": "已修复发布脚本并跑通测试"}
        ],
        "messages": []
    });

    let report = consolidate_session_snapshot(&root, &session).unwrap();
    assert_eq!(report.episode_id, "ep:sess-1");
    // 连续惊喜度：新颖度 + 纠正/恢复 + 工具/技能多样性，不再锁死在旧的 0.85 档。
    assert!(report.gated, "高惊喜会话必须触发提案闸门");
    assert!(report.proposal_id.is_some());

    let conn = open(&root).unwrap();
    let episode = load_node(&conn, "ep:sess-1")
        .unwrap()
        .expect("会话必须落成 episode 节点");
    assert_eq!(episode.kind, "episode");
    assert!(episode.scope.starts_with("project:"), "工作区非空必须是 project 作用域");
    assert!(
        episode.surprise > SURPRISE_GATE,
        "连续惊喜度必须超过闸门，实际 {}",
        episode.surprise
    );
    assert!(
        (episode.surprise - 0.85).abs() > 1e-6,
        "不能再锁死在旧的 0.85 档位，实际 {}",
        episode.surprise
    );
    assert!(episode.body.contains("工具：Edit, Grep, Read"));
    assert!(episode.body.contains("技能：release"));

    let used: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mind_edges WHERE src_id = 'ep:sess-1' AND kind = 'used_tool'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let skills: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mind_edges WHERE src_id = 'ep:sess-1' AND kind = 'applied_skill'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(used, 3);
    assert_eq!(skills, 1);

    // 活跃 Persona 原封不动（正文 / 作用域 / promoted 全都没变）。
    let persona = load_node(&conn, "persona:keep").unwrap().unwrap();
    assert_eq!(persona.body, "原始人格正文");
    assert_eq!(persona.scope, "ai");
    assert!(!persona.promoted);
    assert_eq!(stats(&root).unwrap()["pendingProposals"], json!(1));

    // 重复保存：边不重复、提案不重复。
    consolidate_session_snapshot(&root, &session).unwrap();
    let used_again: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mind_edges WHERE src_id = 'ep:sess-1' AND kind = 'used_tool'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(used_again, 3);
    assert_eq!(stats(&root).unwrap()["pendingProposals"], json!(1));
    let _ = std::fs::remove_dir_all(&root);
}
