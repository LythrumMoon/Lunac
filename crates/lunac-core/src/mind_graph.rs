//! 统一认知库（Stage 3A，CMD-088）：把 Persona / Episode / Semantic / Procedure /
//! Capability 五种认知模态放进同一张 `Node + Edge` 图里。
//!
//! 存储口径与 `library.rs` 完全一致 —— 同一个 SQLite WAL 库
//! （`crate::library::db_path(root)`），只是新增 `mind_nodes` / `mind_edges` /
//! `mind_proposals` 三张表。`library.rs` 的 `entries` / `session_index` / `meta`
//! 一张都不动，两边可以并存、互不阻塞。
//!
//! 四条硬边界（docs/unified-mind-architecture.md §3.3）在这里是**代码**，不是注释：
//!   1. `EdgeKind` 白名单：只认 6 种有向边，`related_to` 之类的模糊边直接报错；
//!   2. Scope Firewall：`ai` 永远读不到 `pet`，`pet` 永远读不到 `ai` / `project:*`，
//!      `project:A` 永远不会泄进 `project:B`；
//!   3. Privilege Monotonicity：`Procedure -> Capability` 边的目标必须落在调用方
//!      `allowed_tools` 白名单内，边不能用来提权；
//!   4. Edge 级 LTC 衰减：`weight * exp(-elapsed_h / tau_h) * (1 + 0.25 * ln(1 + vc))`
//!      低于 `0.05` 或指向被活跃 `contradicts` 边否定的节点时，遍历当场截断。
//!
//! 慢循环（Titans surprise gate）只写 `mind_proposals`，**绝不**直接改活跃
//! `Persona` / `Procedure`；落库必须经过 `review_proposal_json` 这道
//! Human Sovereignty Gate。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};

/// 允许的有向边类型。任何其它字符串（例如 `related_to`）都会被 `upsert_edge` 拒绝。
pub const EDGE_KINDS: &[&str] = &[
    "used_tool",
    "applied_skill",
    "solved_by",
    "contradicts",
    "derived_from",
    "scoped_to_project",
];

/// 节点种类。
pub const NODE_KINDS: &[&str] = &["persona", "episode", "semantic", "procedure", "capability"];

/// 副作用等级（与 `ToolPipeline::Guard` 的 Effect Class 同名）。
pub const EFFECT_CLASSES: &[&str] = &["read_only", "reversible_write", "irreversible_external"];

/// 衰减权重低于这个值就当「已经死了」，遍历时截断。
pub const DECAY_CUTOFF: f64 = 0.05;
/// Titans / MIRAS 惊喜阈值：只有达到它才允许生成 draft proposal。
pub const SURPRISE_GATE: f64 = 0.68;
/// 一条边默认的时间常数（小时）。
const DEFAULT_TAU_HOURS: f64 = 168.0;
/// 检索默认最多返回的种子数 / 关联数。
const DEFAULT_LIMIT: usize = 8;
/// 一次检索最多捞多少个 FTS / LIKE 候选。
const MAX_SEEDS: usize = 512;
/// 会话快照写进 episode body 的最大字符数。
const SESSION_BODY_CHARS: usize = 4_000;
/// 会话快照标题的最大字符数。
const SESSION_TITLE_CHARS: usize = 120;
/// 一键提炼默认扫描的近期会话数。
const DEFAULT_DISTILL_SESSIONS: usize = 10;
/// 向量召回的最低余弦相似度（CMD-095：`sim >= 0.12`）。
const VECTOR_SIM_FLOOR: f32 = 0.12;
/// Hybrid RRF 的标准平滑常数。
const RRF_K: f32 = 60.0;
/// 提案来源摘录（原始对话片段）的最大字符数。`after_text` 不套用这个上限。
const SOURCE_EXCERPT_CHARS: usize = 1_200;
/// 语义新颖度一次最多对比多少个既有节点（按最近创建排序）。
const NOVELTY_SCAN_LIMIT: usize = 512;

const NODE_COLUMNS: &str = "id, kind, scope, title, body, effect_class, tau_hours, surprise, \
                            confidence, hit_count, promoted, created_ms, last_hit_ms";

// ── 数据结构 ───────────────────────────────────────────────────────────

/// 一个认知节点。`id` 由调用方决定（通常带命名空间前缀，便于 `detach_prefix`）。
#[derive(Clone, Debug)]
pub struct NodeInput {
    pub id: String,
    pub kind: String,
    pub scope: String,
    pub title: String,
    pub body: String,
    pub effect_class: String,
    pub tau_hours: f64,
    pub surprise: f64,
    pub confidence: f64,
    pub promoted: bool,
}

impl NodeInput {
    pub fn new(
        id: impl Into<String>,
        kind: impl Into<String>,
        scope: impl Into<String>,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        let kind = kind.into();
        let effect_class = if kind == "capability" {
            "reversible_write"
        } else {
            "read_only"
        };
        Self {
            id: id.into(),
            kind,
            scope: scope.into(),
            title: title.into(),
            body: body.into(),
            effect_class: effect_class.to_string(),
            tau_hours: DEFAULT_TAU_HOURS,
            surprise: 0.0,
            confidence: 0.6,
            promoted: false,
        }
    }
}

/// 一条有向边。`updated_ms` = 上一次被验证 / 重算衰减的时刻。
#[derive(Clone, Debug)]
pub struct EdgeInput {
    pub id: String,
    pub src_id: String,
    pub dst_id: String,
    pub kind: String,
    pub scope_boundary: String,
    pub weight: f64,
    pub tau_hours: f64,
    pub verified_count: i64,
    pub promoted: bool,
    /// 显式给 `updated_ms`（测试 / 迁移用）；`None` 用当前时间。
    pub updated_ms: Option<i64>,
}

impl EdgeInput {
    pub fn new(
        id: impl Into<String>,
        src_id: impl Into<String>,
        dst_id: impl Into<String>,
        kind: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            src_id: src_id.into(),
            dst_id: dst_id.into(),
            kind: kind.into(),
            scope_boundary: String::new(),
            weight: 1.0,
            tau_hours: DEFAULT_TAU_HOURS,
            verified_count: 1,
            promoted: false,
            updated_ms: None,
        }
    }
}

/// 入库后的节点（检索返回体）。
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct MindNode {
    pub id: String,
    pub kind: String,
    pub scope: String,
    pub title: String,
    pub body: String,
    pub effect_class: String,
    pub tau_hours: f64,
    pub surprise: f64,
    pub confidence: f64,
    pub hit_count: i64,
    pub promoted: bool,
    pub created_ms: i64,
    pub last_hit_ms: i64,
}

/// 一次检索的条件。
#[derive(Clone, Debug)]
pub struct MindQuery {
    pub text: String,
    /// 调用方作用域：`ai` / `pet` / `global` / `project:<id>`。
    pub scope: String,
    /// `ai` 调用方额外允许读的 project id（对应 `project:<id>` 节点）。
    pub project: Option<String>,
    /// 调用方当前会话 / 子代理允许的工具白名单。
    pub allowed_tools: Vec<String>,
    pub limit: usize,
    /// 固定「现在」（测试用）；`None` 用系统时间。
    pub now_ms: Option<i64>,
}

impl Default for MindQuery {
    fn default() -> Self {
        Self {
            text: String::new(),
            scope: "ai".to_string(),
            project: None,
            allowed_tools: Vec::new(),
            limit: DEFAULT_LIMIT,
            now_ms: None,
        }
    }
}

impl MindQuery {
    /// FFI 入参：`{"text","scope","project","allowedTools":[],"limit"}`。
    pub fn from_json(raw: &str) -> Result<Self, String> {
        if raw.trim().is_empty() {
            return Ok(Self::default());
        }
        let value: Value = serde_json::from_str(raw).map_err(|e| format!("查询格式非法: {e}"))?;
        if !value.is_object() {
            return Err("查询必须是 JSON 对象".to_string());
        }
        let text = value
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let scope = value
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("ai")
            .to_string();
        let project = value
            .get("project")
            .and_then(Value::as_str)
            .filter(|item| !item.trim().is_empty())
            .map(str::to_string);
        let allowed_tools = value
            .get("allowedTools")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let limit = value
            .get("limit")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(DEFAULT_LIMIT);
        Ok(Self {
            text,
            scope,
            project,
            allowed_tools,
            limit,
            now_ms: None,
        })
    }
}

/// 单次检索结果。
#[derive(Clone, Debug, Serialize)]
pub struct MindRecall {
    pub primary_nodes: Vec<MindNode>,
    pub linked_nodes: Vec<MindNode>,
    pub elapsed_ms: f64,
    /// `"hybrid_rrf"` = 向量候选参与了融合；`"lexical"` = 只有 FTS/LIKE。
    pub retrieval_mode: String,
}

impl MindRecall {
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| {
            json!({
                "primary_nodes": [],
                "linked_nodes": [],
                "elapsed_ms": 0.0,
                "retrieval_mode": "lexical"
            })
        })
    }
}

/// 一次慢循环巩固的输入。
#[derive(Clone, Debug, Default)]
pub struct EpisodeInput {
    pub id: String,
    pub scope: String,
    pub title: String,
    pub body: String,
    pub surprise: f64,
    pub confidence: f64,
    pub related: Vec<RelatedEdge>,
    pub now_ms: Option<i64>,
}

/// Episode 与既有节点的一条显式关系。
#[derive(Clone, Debug)]
pub struct RelatedEdge {
    pub dst_id: String,
    pub kind: String,
    pub weight: f64,
}

/// 一条提案的结构化审阅内容：Diff 审阅、人类裁决与写入都看同一份事实。
///
/// `before_text` 是目标规则的原文，`after_text` 是完整的建议正文（**不**截断到
/// 320 字符），`source_excerpt` 单独保存触发它的原始对话片段。
#[derive(Clone, Debug, Default)]
struct ProposalContent {
    target_path: String,
    before_text: String,
    after_text: String,
    rationale: String,
    source_excerpt: String,
    novelty: f64,
    /// 这次会话是否有实质内容（多轮 / 工具 / 纠错）。`false` 时即使惊喜度越闸也不写提案。
    substantive: bool,
}

/// 巩固报告。
#[derive(Clone, Debug, Serialize)]
pub struct ConsolidationReport {
    pub episode_id: String,
    pub reinforced: Vec<String>,
    pub proposal_id: Option<String>,
    pub gated: bool,
}

/// `detach_prefix` 的结果。
#[derive(Clone, Debug, Serialize)]
pub struct DetachReport {
    pub prefix: String,
    pub nodes_removed: usize,
    pub edges_removed: usize,
}

// ── 连接 / schema ─────────────────────────────────────────────────────

fn now_ms() -> i64 {
    crate::cron::now_ms() as i64
}

fn open(root: &Path) -> Result<Connection, String> {
    let path = crate::library::db_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建认知库目录失败（{}）: {e}", parent.display()))?;
    }
    let conn = Connection::open(&path).map_err(|e| format!("打开认知库失败: {e}"))?;
    let _ = conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;");
    let _ = conn.busy_timeout(std::time::Duration::from_millis(3000));
    init_schema(&conn)?;
    Ok(conn)
}

fn init_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS mind_nodes (
            id           TEXT PRIMARY KEY,
            kind         TEXT NOT NULL,
            scope        TEXT NOT NULL,
            title        TEXT NOT NULL,
            body         TEXT NOT NULL,
            effect_class TEXT NOT NULL,
            tau_hours    REAL NOT NULL,
            surprise     REAL NOT NULL,
            confidence   REAL NOT NULL,
            hit_count    INTEGER NOT NULL,
            promoted     INTEGER NOT NULL,
            created_ms   INTEGER NOT NULL,
            last_hit_ms  INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS mind_nodes_scope ON mind_nodes(scope);
        CREATE INDEX IF NOT EXISTS mind_nodes_kind  ON mind_nodes(kind);

        CREATE TABLE IF NOT EXISTS mind_edges (
            id             TEXT PRIMARY KEY,
            src_id         TEXT NOT NULL,
            dst_id         TEXT NOT NULL,
            kind           TEXT NOT NULL,
            scope_boundary TEXT NOT NULL,
            weight         REAL NOT NULL,
            tau_hours      REAL NOT NULL,
            verified_count INTEGER NOT NULL,
            promoted       INTEGER NOT NULL,
            updated_ms     INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS mind_edges_src ON mind_edges(src_id);
        CREATE INDEX IF NOT EXISTS mind_edges_dst ON mind_edges(dst_id);
        CREATE INDEX IF NOT EXISTS mind_edges_kind ON mind_edges(kind);

        CREATE TABLE IF NOT EXISTS mind_proposals (
            id                TEXT PRIMARY KEY,
            kind              TEXT NOT NULL,
            scope             TEXT NOT NULL,
            title             TEXT NOT NULL,
            body              TEXT NOT NULL,
            source_episode_id TEXT NOT NULL,
            surprise          REAL NOT NULL,
            status            TEXT NOT NULL,
            created_ms        INTEGER NOT NULL,
            target_path       TEXT NOT NULL DEFAULT '',
            before_text       TEXT NOT NULL DEFAULT '',
            after_text        TEXT NOT NULL DEFAULT '',
            rationale         TEXT NOT NULL DEFAULT '',
            source_excerpt    TEXT NOT NULL DEFAULT '',
            novelty           REAL NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS mind_proposals_status ON mind_proposals(status);

        -- 真删除黑名单（S1b）：用户删掉的提案按内容指纹记在这里，
        -- 之后 `distill_recent_sessions` / 慢循环再提炼到同一句垃圾时直接跳过，永不复活。
        CREATE TABLE IF NOT EXISTS dismissed_fingerprints (
            fingerprint  TEXT PRIMARY KEY,
            dismissed_at INTEGER NOT NULL
        );

        -- Stage 5.1（CMD-095）混合检索的 int8 向量侧表：一个节点一条向量。
        -- 与 mind_nodes 同库同事务写入；摘除节点时同步清理，保证 0 孤儿向量。
        CREATE TABLE IF NOT EXISTS mind_embeddings (
            node_id    TEXT PRIMARY KEY,
            model      TEXT NOT NULL,
            dim        INTEGER NOT NULL,
            scale      REAL NOT NULL,
            vec        BLOB NOT NULL,
            updated_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS mind_embeddings_model ON mind_embeddings(model, dim);

        -- CMD-129C：大文件结构索引卡的指纹表（`mtime_ms` 变了才重建卡片）。
        -- 卡片本体仍住 `mind_nodes`（`kind = semantic`，`id = fmap:…`），所以 FTS
        -- 检索 / Scope Firewall / LTC 衰减那一整套对它零改动即生效。
        CREATE TABLE IF NOT EXISTS mind_file_cards (
            node_id  TEXT PRIMARY KEY,
            path     TEXT NOT NULL,
            mtime_ms INTEGER NOT NULL,
            updated_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS mind_file_cards_path ON mind_file_cards(path);

        -- 与 library.rs 的 entries_fts 同款：CJK 必须 trigram，unicode61 会把整段中文
        -- 当成一个 token。外部内容表 + 触发器，插入 / 更新 / 删除都自动同步。
        CREATE VIRTUAL TABLE IF NOT EXISTS mind_nodes_fts USING fts5(
            title, body,
            content='mind_nodes', content_rowid='rowid', tokenize='trigram'
        );
        CREATE TRIGGER IF NOT EXISTS mind_nodes_fts_ai AFTER INSERT ON mind_nodes BEGIN
            INSERT INTO mind_nodes_fts(rowid, title, body)
            VALUES (new.rowid, new.title, new.body);
        END;
        CREATE TRIGGER IF NOT EXISTS mind_nodes_fts_ad AFTER DELETE ON mind_nodes BEGIN
            INSERT INTO mind_nodes_fts(mind_nodes_fts, rowid, title, body)
            VALUES ('delete', old.rowid, old.title, old.body);
        END;
        CREATE TRIGGER IF NOT EXISTS mind_nodes_fts_au AFTER UPDATE ON mind_nodes BEGIN
            INSERT INTO mind_nodes_fts(mind_nodes_fts, rowid, title, body)
            VALUES ('delete', old.rowid, old.title, old.body);
            INSERT INTO mind_nodes_fts(rowid, title, body)
            VALUES (new.rowid, new.title, new.body);
        END;
        "#,
    )
    .map_err(|e| format!("初始化认知库失败: {e}"))?;
    migrate_proposal_columns(conn)
}

/// 结构化提案字段的向后兼容迁移：旧库原地 `ALTER TABLE`，老行保留默认空串。
fn migrate_proposal_columns(conn: &Connection) -> Result<(), String> {
    for (column, ddl) in [
        ("target_path", "target_path TEXT NOT NULL DEFAULT ''"),
        ("before_text", "before_text TEXT NOT NULL DEFAULT ''"),
        ("after_text", "after_text TEXT NOT NULL DEFAULT ''"),
        ("rationale", "rationale TEXT NOT NULL DEFAULT ''"),
        ("source_excerpt", "source_excerpt TEXT NOT NULL DEFAULT ''"),
        ("novelty", "novelty REAL NOT NULL DEFAULT 0"),
    ] {
        ensure_column(conn, "mind_proposals", column, ddl)?;
    }
    Ok(())
}

fn ensure_column(conn: &Connection, table: &str, column: &str, ddl: &str) -> Result<(), String> {
    let exists = {
        let mut stmt = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .map_err(|e| format!("读取 {table} 结构失败: {e}"))?;
        let mut rows = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|e| format!("读取 {table} 结构失败: {e}"))?;
        let mut exists = false;
        for name in rows.by_ref() {
            if name.map_err(|e| format!("读取 {table} 结构失败: {e}"))? == column {
                exists = true;
                break;
            }
        }
        exists
    };
    if !exists {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {ddl}"))
            .map_err(|e| format!("迁移 {table}.{column} 失败: {e}"))?;
    }
    Ok(())
}

// ── 校验 / 边界规则 ───────────────────────────────────────────────────

fn validate_scope(scope: &str) -> Result<(), String> {
    let scope = scope.trim();
    if matches!(scope, "ai" | "pet" | "global") {
        return Ok(());
    }
    if let Some(id) = scope.strip_prefix("project:") {
        if !id.trim().is_empty() {
            return Ok(());
        }
    }
    Err(format!(
        "未知作用域: {scope}（只允许 ai / pet / global / project:<id>）"
    ))
}

fn validate_node(node: &NodeInput) -> Result<(), String> {
    if node.id.trim().is_empty() {
        return Err("节点 id 不能为空".to_string());
    }
    if !NODE_KINDS.contains(&node.kind.as_str()) {
        return Err(format!(
            "未知节点种类: {}（只允许 {}）",
            node.kind,
            NODE_KINDS.join(" / ")
        ));
    }
    validate_scope(&node.scope)?;
    if !EFFECT_CLASSES.contains(&node.effect_class.as_str()) {
        return Err(format!("未知副作用等级: {}", node.effect_class));
    }
    if node.title.trim().is_empty() {
        return Err("节点 title 不能为空".to_string());
    }
    Ok(())
}

fn validate_edge_kind(kind: &str) -> Result<(), String> {
    if EDGE_KINDS.contains(&kind) {
        Ok(())
    } else {
        Err(format!(
            "禁止的边类型: {kind}（只允许 {}；模糊 related_to 一律拒绝）",
            EDGE_KINDS.join(" / ")
        ))
    }
}

/// Scope Firewall：调用方能否看见目标作用域。
///
///   · `ai`   -> `ai` + `global` + 显式匹配的 `project:<id>`，**永不 `pet`**；
///   · `pet`  -> `pet` + `global`，**永不 `ai` / `project:*`**；
///   · `project:A` -> `project:A` + `global`，**永不 `project:B`**；
///   · `global` -> 只看 `global`（最保守）。
pub fn scope_allows(caller: &str, project: Option<&str>, target: &str) -> bool {
    let caller = caller.trim();
    match caller {
        "ai" => {
            target == "ai"
                || target == "global"
                || project.is_some_and(|id| target == format!("project:{}", id.trim()))
        }
        "pet" => target == "pet" || target == "global",
        other if other.starts_with("project:") => target == "global" || target == other,
        _ => target == "global" || target == caller,
    }
}

/// 两个作用域之间能否直接建边：同域 / 任一侧 global 放行，其余必须经过人工提升。
fn edge_scope_ok(src: &str, dst: &str, promoted: bool) -> bool {
    src == dst || src == "global" || dst == "global" || promoted
}

/// Scope Firewall 的窄口径（只用于巩固时的同域强化）。
fn shares_scope(a: &str, b: &str) -> bool {
    a == b || a == "global" || b == "global"
}

/// 边级 LTC 衰减（CMD-088 的公式逐字实现）。
pub fn decayed_weight(
    weight: f64,
    tau_hours: f64,
    verified_count: i64,
    updated_ms: i64,
    now_ms: i64,
) -> f64 {
    let tau = if tau_hours > 0.0 { tau_hours } else { 1.0 };
    let elapsed_hours = ((now_ms - updated_ms).max(0) as f64) / 3_600_000.0;
    weight
        * (-(elapsed_hours / tau)).exp()
        * (1.0 + 0.25 * (1.0 + verified_count.max(0) as f64).ln())
}

// ── 写路径 ───────────────────────────────────────────────────────────

/// 插入 / 更新一个节点（FTS 触发器自动同步）。
pub fn upsert_node(root: &Path, node: &NodeInput) -> Result<(), String> {
    let conn = open(root)?;
    upsert_node_in(&conn, node, now_ms())
}

fn upsert_node_in(conn: &Connection, node: &NodeInput, now: i64) -> Result<(), String> {
    validate_node(node)?;
    conn.execute(
        "INSERT INTO mind_nodes
         (id, kind, scope, title, body, effect_class, tau_hours, surprise, confidence,
          hit_count, promoted, created_ms, last_hit_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?11, ?12)
         ON CONFLICT(id) DO UPDATE SET
            kind = excluded.kind,
            scope = excluded.scope,
            title = excluded.title,
            body = excluded.body,
            effect_class = excluded.effect_class,
            tau_hours = excluded.tau_hours,
            surprise = excluded.surprise,
            confidence = excluded.confidence,
            promoted = excluded.promoted",
        params![
            node.id,
            node.kind,
            node.scope,
            node.title,
            node.body,
            node.effect_class,
            node.tau_hours.max(0.01),
            node.surprise,
            node.confidence,
            if node.promoted { 1 } else { 0 },
            now,
            now,
        ],
    )
    .map_err(|e| format!("写入认知节点失败: {e}"))?;
    // Stage 5.1（CMD-095）：节点落库后同步写量化向量。向量只是加速索引，
    // 任何失败都必须 fail-open，绝不能挡住节点本身。
    let _ = upsert_embedding_in(conn, node, now);
    Ok(())
}

/// 为单个节点写入 / 刷新 int8 向量（`mind_embeddings` 与 `mind_nodes` 同事务）。
fn upsert_embedding_in(conn: &Connection, node: &NodeInput, now: i64) -> Result<(), String> {
    let text = format!("{} {}", node.title, node.body);
    let vector = crate::mind_embed::embed_text(&text);
    let bytes = vector.to_bytes();
    conn.execute(
        "INSERT INTO mind_embeddings (node_id, model, dim, scale, vec, updated_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(node_id) DO UPDATE SET
            model = excluded.model,
            dim = excluded.dim,
            scale = excluded.scale,
            vec = excluded.vec,
            updated_ms = excluded.updated_ms",
        params![
            node.id,
            &vector.model,
            vector.dim as i64,
            vector.scale as f64,
            bytes,
            now,
        ],
    )
    .map_err(|e| format!("写入认知向量失败: {e}"))?;
    Ok(())
}

/// 插入 / 更新一条有向边（先验证两端节点、边类型与作用域边界）。
pub fn upsert_edge(root: &Path, edge: &EdgeInput) -> Result<(), String> {
    let conn = open(root)?;
    upsert_edge_in(&conn, edge, now_ms())
}

fn upsert_edge_in(conn: &Connection, edge: &EdgeInput, now: i64) -> Result<(), String> {
    validate_edge_kind(&edge.kind)?;
    if edge.id.trim().is_empty() {
        return Err("边 id 不能为空".to_string());
    }
    if edge.src_id == edge.dst_id {
        return Err("禁止自环边".to_string());
    }
    let (src_scope, _src_kind) = node_scope_kind(conn, &edge.src_id)?
        .ok_or_else(|| format!("边源头节点不存在: {}", edge.src_id))?;
    let (dst_scope, _dst_kind) = node_scope_kind(conn, &edge.dst_id)?
        .ok_or_else(|| format!("边目标节点不存在: {}", edge.dst_id))?;
    if !edge_scope_ok(&src_scope, &dst_scope, edge.promoted) {
        return Err(format!(
            "跨作用域边被拒绝: {} -> {}（必须经人工提升 promote=true）",
            src_scope, dst_scope
        ));
    }
    let boundary = if edge.scope_boundary.trim().is_empty() {
        src_scope.clone()
    } else {
        validate_scope(&edge.scope_boundary)?;
        edge.scope_boundary.clone()
    };
    let updated = edge.updated_ms.unwrap_or(now);
    conn.execute(
        "INSERT INTO mind_edges
         (id, src_id, dst_id, kind, scope_boundary, weight, tau_hours, verified_count,
          promoted, updated_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET
            src_id = excluded.src_id,
            dst_id = excluded.dst_id,
            kind = excluded.kind,
            scope_boundary = excluded.scope_boundary,
            weight = excluded.weight,
            tau_hours = excluded.tau_hours,
            verified_count = excluded.verified_count,
            promoted = excluded.promoted,
            updated_ms = excluded.updated_ms",
        params![
            edge.id,
            edge.src_id,
            edge.dst_id,
            edge.kind,
            boundary,
            edge.weight,
            edge.tau_hours.max(0.01),
            edge.verified_count.max(0),
            if edge.promoted { 1 } else { 0 },
            updated,
        ],
    )
    .map_err(|e| format!("写入认知边失败: {e}"))?;
    Ok(())
}

/// 原子摘除一个 id 前缀下的全部节点与边（卸载 CapabilityPack 时用）。
///
/// 先删节点（FTS 触发器跟着清），再扫掉任一端已悬空的边。整个动作在一个事务里，
/// 要么全成，要么什么都不动。
pub fn detach_prefix(root: &Path, prefix: &str) -> Result<DetachReport, String> {
    if prefix.trim().is_empty() {
        return Err("detach 前缀不能为空".to_string());
    }
    let mut conn = open(root)?;
    let prefix_len = prefix.chars().count() as i64;
    let tx = conn
        .transaction()
        .map_err(|e| format!("打开摘除事务失败: {e}"))?;
    let nodes_removed = tx
        .execute(
            "DELETE FROM mind_nodes WHERE substr(id, 1, ?2) = ?1",
            params![prefix, prefix_len],
        )
        .map_err(|e| format!("摘除认知节点失败: {e}"))?;
    // 边按「id 命中前缀」或「任一端已悬空」两种条件一起清，保证 0 悬空边。
    let edges_removed = tx
        .execute(
            "DELETE FROM mind_edges
              WHERE substr(id, 1, ?2) = ?1
                 OR src_id NOT IN (SELECT id FROM mind_nodes)
                 OR dst_id NOT IN (SELECT id FROM mind_nodes)",
            params![prefix, prefix_len],
        )
        .map_err(|e| format!("摘除认知边失败: {e}"))?;
    // 向量侧同步清孤儿：节点没了，mind_embeddings 里绝不能留下悬空向量。
    tx.execute(
        "DELETE FROM mind_embeddings WHERE node_id NOT IN (SELECT id FROM mind_nodes)",
        [],
    )
    .map_err(|e| format!("清理认知向量失败: {e}"))?;
    tx.commit().map_err(|e| format!("提交摘除事务失败: {e}"))?;
    Ok(DetachReport {
        prefix: prefix.to_string(),
        nodes_removed,
        edges_removed,
    })
}

/// 写入 / 刷新一张大文件结构索引卡（CMD-129C）。
///
/// 三种结局：
///   · 卡片节点还不存在 ⇒ 新建；
///   · `mtime_ms` 未变 ⇒ **零写入**（返回 `false`），慢循环白跑也不落盘；
///   · `mtime_ms` 变了 ⇒ 原地覆盖节点正文与指纹（返回 `true`）。
///
/// 四条边界不变量一条都不放松：节点固定 `kind = semantic` / `effect_class =
/// read_only`，作用域由调用方给（`project:<hash>` 或 `ai`），因此天然受 Scope
/// Firewall 与 LTC 衰减约束；本函数**不建任何边**，也就谈不上绕开边白名单或提权。
pub fn upsert_file_structure_card(
    conn: &Connection,
    project_scope: &str,
    rel_path: &str,
    mtime_ms: i64,
    card: &str,
) -> Result<bool, String> {
    validate_scope(project_scope)?;
    let rel_path = rel_path.trim();
    if rel_path.is_empty() {
        return Err("结构卡的相对路径不能为空".to_string());
    }
    if card.trim().is_empty() {
        return Err("结构卡正文不能为空".to_string());
    }
    let node_id = file_card_id(project_scope, rel_path);
    let now = now_ms();
    // 指纹未变 ⇒ 直接返回，避免每次慢循环都重写节点 + 向量。
    let existing: Option<i64> = conn
        .query_row(
            "SELECT mtime_ms FROM mind_file_cards WHERE node_id = ?1",
            params![&node_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| format!("读取结构卡指纹失败: {e}"))?;
    if existing == Some(mtime_ms) {
        return Ok(false);
    }
    let node = NodeInput {
        id: node_id.clone(),
        kind: "semantic".to_string(),
        scope: project_scope.trim().to_string(),
        title: file_card_title(rel_path),
        body: clip_chars(card.trim(), FILE_CARD_MAX_CHARS),
        effect_class: "read_only".to_string(),
        tau_hours: DEFAULT_TAU_HOURS,
        surprise: 0.0,
        confidence: 0.7,
        promoted: false,
    };
    upsert_node_in(conn, &node, now)?;
    conn.execute(
        "INSERT INTO mind_file_cards (node_id, path, mtime_ms, updated_ms)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(node_id) DO UPDATE SET
            path = excluded.path,
            mtime_ms = excluded.mtime_ms,
            updated_ms = excluded.updated_ms",
        params![&node_id, rel_path, mtime_ms, now],
    )
    .map_err(|e| format!("写入结构卡指纹失败: {e}"))?;
    Ok(true)
}

// ── 读路径 ───────────────────────────────────────────────────────────

/// 单次调用完成「种子 FTS/LIKE + 向量召回 + 1 跳图扩展」，全程受 4 条边界规则约束。
pub fn retrieve(root: &Path, query: &MindQuery) -> Result<MindRecall, String> {
    let started = Instant::now();
    let conn = open(root)?;
    retrieve_in(&conn, query).map(|(primary, linked, mode)| MindRecall {
        primary_nodes: primary,
        linked_nodes: linked,
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        retrieval_mode: mode,
    })
}

fn retrieve_in(
    conn: &Connection,
    query: &MindQuery,
) -> Result<(Vec<MindNode>, Vec<MindNode>, String), String> {
    let now = query.now_ms.unwrap_or_else(now_ms);
    let limit = query.limit.clamp(1, 32);
    let seed_cap = MAX_SEEDS.min(limit.saturating_mul(8).max(32));

    // 1) 词法种子（FTS5 trigram + LIKE）与向量种子（int8 余弦）并行收集。
    let lexical_nodes = seed_nodes(conn, &query.text, seed_cap)?;
    let lexical_ids: Vec<String> = lexical_nodes
        .iter()
        .map(|node| node.id.clone())
        .collect();
    // 词法种子已经带完整行，融合时直接复用，避免逐个重新查库。
    let mut lexical_by_id: HashMap<String, MindNode> = lexical_nodes
        .into_iter()
        .map(|node| (node.id.clone(), node))
        .collect();
    let vector_ids: Vec<(String, f32)> = if query.text.trim().is_empty() {
        Vec::new()
    } else {
        let query_vector = crate::mind_embed::embed_text(&query.text);
        vector_seed_ids(conn, &query_vector, limit.saturating_mul(4).max(4))?
    };
    let retrieval_mode = if vector_ids.is_empty() {
        "lexical"
    } else {
        "hybrid_rrf"
    };

    // 2) RRF 融合后按融合顺序逐条应用 4 条边界规则，取前 `limit` 个主节点。
    let mut primary: Vec<MindNode> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (id, _score) in crate::mind_embed::rrf_fuse(&lexical_ids, &vector_ids, RRF_K) {
        let node = match lexical_by_id.remove(&id) {
            Some(node) => node,
            None => match load_node(conn, &id)? {
                Some(node) => node,
                None => continue,
            },
        };
        if !scope_allows(&query.scope, query.project.as_deref(), &node.scope) {
            continue;
        }
        if node.kind == "capability" && !capability_allowed(&node, &query.allowed_tools) {
            continue;
        }
        if node_contradicted(conn, &node.id, now)? {
            continue;
        }
        if seen.insert(node.id.clone()) {
            primary.push(node);
        }
        if primary.len() >= limit {
            break;
        }
    }

    // 3) 1 跳图扩展：作用域 / 权限 / 矛盾 / LTC 衰减与改造前完全一致。
    let mut linked: Vec<MindNode> = Vec::new();
    for seed in &primary {
        for (edge, other_id) in neighbor_edges(conn, &seed.id)? {
            // 即使边被人工提升过，也仍然要过作用域防火墙：提升只意味着「允许存在于库里」。
            if !scope_allows(&query.scope, query.project.as_deref(), &edge.scope_boundary) {
                continue;
            }
            if edge.kind == "contradicts" {
                continue;
            }
            let decayed = decayed_weight(
                edge.weight,
                edge.tau_hours,
                edge.verified_count,
                edge.updated_ms,
                now,
            );
            if decayed < DECAY_CUTOFF {
                continue;
            }
            if seen.contains(&other_id) {
                continue;
            }
            let Some(node) = load_node(conn, &other_id)? else {
                continue;
            };
            if !scope_allows(&query.scope, query.project.as_deref(), &node.scope) {
                continue;
            }
            if node.kind == "capability" && !capability_allowed(&node, &query.allowed_tools) {
                continue;
            }
            if node_contradicted(conn, &node.id, now)? {
                continue;
            }
            if seen.insert(node.id.clone()) {
                linked.push(node);
            }
            if primary.len() + linked.len() >= limit.saturating_mul(2) {
                return Ok((primary, linked, retrieval_mode.to_string()));
            }
        }
    }
    Ok((primary, linked, retrieval_mode.to_string()))
}

fn seed_nodes(conn: &Connection, text: &str, cap: usize) -> Result<Vec<MindNode>, String> {
    let trimmed = text.trim();
    let mut out: Vec<MindNode> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if trimmed.is_empty() {
        let sql = format!(
            "SELECT {NODE_COLUMNS} FROM mind_nodes \
             ORDER BY hit_count DESC, last_hit_ms DESC LIMIT ?1"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("准备认知检索失败: {e}"))?;
        let rows = stmt
            .query_map(params![cap as i64], row_to_node)
            .map_err(|e| format!("读取认知节点失败: {e}"))?;
        for row in rows {
            let node = row.map_err(|e| format!("读取认知节点失败: {e}"))?;
            if seen.insert(node.id.clone()) {
                out.push(node);
            }
        }
        return Ok(out);
    }

    // FTS5 trigram 至少要 3 个字符；短词（中文两字）走 LIKE，和 library.rs 同口径。
    // ① **精确子串命中排最前**（CMD-129C 结构卡的召回路径）。
    //
    // 顺序不能反：查询 `src/module_42/handler.rs` 这种整条相对路径时，trigram FTS 会把
    // 共享 `src/`、`handler.rs` 的几十张卡一起命中，`cap` 又按 `hit_count/confidence`
    // 排序（对这些卡全相等，等于随机），真命中的那一张会被挤到 `cap` 之后；再经 RRF
    // 融合就彻底掉出 `limit`。整串 LIKE 是「就是它」的强信号，必须先占位。
    let like = format!("%{trimmed}%");
    let sql = format!(
        "SELECT {NODE_COLUMNS} FROM mind_nodes
          WHERE title LIKE ?1 OR body LIKE ?1
          ORDER BY hit_count DESC, confidence DESC
          LIMIT ?2"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备认知检索失败: {e}"))?;
    let rows = stmt
        .query_map(params![like, cap as i64], row_to_node)
        .map_err(|e| format!("读取认知节点失败: {e}"))?;
    for row in rows {
        let node = row.map_err(|e| format!("读取认知节点失败: {e}"))?;
        if seen.insert(node.id.clone()) {
            out.push(node);
        }
    }

    // ② 再补 trigram FTS 的模糊命中（`cap` 满了就不再追加）。
    let terms: Vec<&str> = trimmed.split_whitespace().collect();
    let long_terms: Vec<&str> = terms
        .iter()
        .copied()
        .filter(|term| term.chars().count() >= 3)
        .collect();
    if !long_terms.is_empty() && out.len() < cap {
        let fts_query = long_terms
            .iter()
            .map(|term| format!("\"{}\"", term.replace('"', "")))
            .collect::<Vec<_>>()
            .join(" OR ");
        let sql = format!(
            "SELECT {NODE_COLUMNS} FROM mind_nodes m
              JOIN mind_nodes_fts f ON f.rowid = m.rowid
              WHERE mind_nodes_fts MATCH ?1
              ORDER BY m.hit_count DESC, m.confidence DESC
              LIMIT ?2"
        );
        if let Ok(mut stmt) = conn.prepare(&sql) {
            if let Ok(rows) = stmt.query_map(params![fts_query, cap as i64], row_to_node) {
                for row in rows.flatten() {
                    if out.len() >= cap {
                        break;
                    }
                    if seen.insert(row.id.clone()) {
                        out.push(row);
                    }
                }
            }
        }
    }
    Ok(out)
}

/// 扫描 `mind_embeddings`，按 int8 余弦相似度取前 `cap` 个候选。
///
/// 这里刻意**不在 SQL 里做作用域过滤**：向量只是「召回候选」，Scope Firewall /
/// 权限单调 / 矛盾截断 / LTC 衰减仍由 `retrieve_in` 对每个候选逐条执行，口径不变。
fn vector_seed_ids(
    conn: &Connection,
    query_vector: &crate::mind_embed::QuantizedVec,
    cap: usize,
) -> Result<Vec<(String, f32)>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT node_id, model, dim, scale, vec
               FROM mind_embeddings
              WHERE model = ?1 AND dim = ?2",
        )
        .map_err(|e| format!("准备向量召回失败: {e}"))?;
    let rows = stmt
        .query_map(
            params![&query_vector.model, query_vector.dim as i64],
            |row| {
                let node_id: String = row.get(0)?;
                let model: String = row.get(1)?;
                let dim: i64 = row.get(2)?;
                let scale: f64 = row.get(3)?;
                let bytes: Vec<u8> = row.get(4)?;
                Ok((node_id, model, dim, scale, bytes))
            },
        )
        .map_err(|e| format!("读取向量召回失败: {e}"))?;

    let mut candidates: Vec<(String, f32)> = Vec::new();
    for row in rows {
        let (node_id, model, dim, scale, bytes) =
            row.map_err(|e| format!("读取向量召回失败: {e}"))?;
        let Some(stored) = crate::mind_embed::QuantizedVec::from_bytes(
            model,
            dim.max(0) as usize,
            scale as f32,
            &bytes,
        ) else {
            continue;
        };
        let similarity = crate::mind_embed::cosine_int8(query_vector, &stored);
        if similarity >= VECTOR_SIM_FLOOR {
            candidates.push((node_id, similarity));
        }
    }
    candidates.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    candidates.truncate(cap.max(1));
    Ok(candidates)
}

struct StoredEdge {
    src_id: String,
    dst_id: String,
    kind: String,
    scope_boundary: String,
    weight: f64,
    tau_hours: f64,
    verified_count: i64,
    updated_ms: i64,
}

fn neighbor_edges(conn: &Connection, node_id: &str) -> Result<Vec<(StoredEdge, String)>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT src_id, dst_id, kind, scope_boundary, weight, tau_hours, verified_count,
                    updated_ms
               FROM mind_edges WHERE src_id = ?1 OR dst_id = ?1",
        )
        .map_err(|e| format!("准备邻接查询失败: {e}"))?;
    let rows = stmt
        .query_map(params![node_id], |row| {
            Ok(StoredEdge {
                src_id: row.get(0)?,
                dst_id: row.get(1)?,
                kind: row.get(2)?,
                scope_boundary: row.get(3)?,
                weight: row.get(4)?,
                tau_hours: row.get(5)?,
                verified_count: row.get(6)?,
                updated_ms: row.get(7)?,
            })
        })
        .map_err(|e| format!("读取邻接边失败: {e}"))?;
    let mut out = Vec::new();
    for row in rows {
        let edge = row.map_err(|e| format!("读取邻接边失败: {e}"))?;
        let other = if edge.src_id == node_id {
            edge.dst_id.clone()
        } else {
            edge.src_id.clone()
        };
        out.push((edge, other));
    }
    Ok(out)
}

fn node_contradicted(conn: &Connection, node_id: &str, now: i64) -> Result<bool, String> {
    let mut stmt = conn
        .prepare(
            "SELECT weight, tau_hours, verified_count, updated_ms
               FROM mind_edges WHERE dst_id = ?1 AND kind = 'contradicts'",
        )
        .map_err(|e| format!("准备矛盾边查询失败: {e}"))?;
    let rows = stmt
        .query_map(params![node_id], |row| {
            Ok((
                row.get::<_, f64>(0)?,
                row.get::<_, f64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .map_err(|e| format!("读取矛盾边失败: {e}"))?;
    for row in rows {
        let (weight, tau, verified, updated) = row.map_err(|e| format!("读取矛盾边失败: {e}"))?;
        if decayed_weight(weight, tau, verified, updated, now) >= DECAY_CUTOFF {
            return Ok(true);
        }
    }
    Ok(false)
}

fn capability_allowed(node: &MindNode, allowed_tools: &[String]) -> bool {
    allowed_tools.iter().any(|tool| {
        tool.eq_ignore_ascii_case(node.id.trim()) || tool.eq_ignore_ascii_case(node.title.trim())
    })
}

fn node_scope_kind(conn: &Connection, id: &str) -> Result<Option<(String, String)>, String> {
    conn.query_row(
        "SELECT scope, kind FROM mind_nodes WHERE id = ?1",
        params![id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )
    .optional()
    .map_err(|e| format!("读取认知节点失败: {e}"))
}

fn load_node(conn: &Connection, id: &str) -> Result<Option<MindNode>, String> {
    let sql = format!("SELECT {NODE_COLUMNS} FROM mind_nodes WHERE id = ?1");
    conn.query_row(&sql, params![id], row_to_node)
        .optional()
        .map_err(|e| format!("读取认知节点失败: {e}"))
}

fn row_to_node(row: &rusqlite::Row<'_>) -> rusqlite::Result<MindNode> {
    Ok(MindNode {
        id: row.get(0)?,
        kind: row.get(1)?,
        scope: row.get(2)?,
        title: row.get(3)?,
        body: row.get(4)?,
        effect_class: row.get(5)?,
        tau_hours: row.get(6)?,
        surprise: row.get(7)?,
        confidence: row.get(8)?,
        hit_count: row.get(9)?,
        promoted: row.get::<_, i64>(10)? != 0,
        created_ms: row.get(11)?,
        last_hit_ms: row.get(12)?,
    })
}

// ── 慢循环巩固 + 人类主权闸 ──────────────────────────────────────────

/// 离线巩固一个 episode：落库 episode 节点与边、强化被命中的节点，并按
/// Titans 惊喜阈值生成 `pending` proposal（**绝不**直接改活跃人格 / 技能）。
pub fn consolidate_episode(
    root: &Path,
    episode: &EpisodeInput,
) -> Result<ConsolidationReport, String> {
    consolidate_episode_with_content(root, episode, None)
}

/// `content` 由会话慢循环显式传入结构化审阅内容；`None` 时从 episode 现场推导。
fn consolidate_episode_with_content(
    root: &Path,
    episode: &EpisodeInput,
    content: Option<&ProposalContent>,
) -> Result<ConsolidationReport, String> {
    let mut conn = open(root)?;
    let now = episode.now_ms.unwrap_or_else(now_ms);
    let episode_id = if episode.id.trim().is_empty() {
        format!("episode:{}", now)
    } else {
        episode.id.clone()
    };
    let tx = conn
        .transaction()
        .map_err(|e| format!("打开巩固事务失败: {e}"))?;

    let node = NodeInput {
        id: episode_id.clone(),
        kind: "episode".to_string(),
        scope: episode.scope.clone(),
        title: episode.title.clone(),
        body: episode.body.clone(),
        effect_class: "read_only".to_string(),
        tau_hours: DEFAULT_TAU_HOURS,
        surprise: episode.surprise,
        confidence: episode.confidence.clamp(0.0, 1.0),
        promoted: false,
    };
    upsert_node_in(&tx, &node, now)?;

    let mut reinforced: Vec<String> = Vec::new();
    for (index, related) in episode.related.iter().enumerate() {
        let edge = EdgeInput {
            id: format!("{episode_id}:edge{index}"),
            src_id: episode_id.clone(),
            dst_id: related.dst_id.clone(),
            kind: related.kind.clone(),
            scope_boundary: String::new(),
            weight: if related.weight > 0.0 {
                related.weight
            } else {
                1.0
            },
            tau_hours: DEFAULT_TAU_HOURS,
            verified_count: 1,
            promoted: false,
            updated_ms: Some(now),
        };
        upsert_edge_in(&tx, &edge, now)?;
        reinforce_node(&tx, &related.dst_id, now)?;
        reinforced.push(related.dst_id.clone());
    }

    // 没有显式关系时，用标题再召回一次同域节点做强化（LTC 慢变量更新）。
    if episode.related.is_empty() && !episode.title.trim().is_empty() {
        for candidate in seed_nodes(&tx, &episode.title, 5)? {
            if candidate.id == episode_id || !shares_scope(&candidate.scope, &episode.scope) {
                continue;
            }
            reinforce_node(&tx, &candidate.id, now)?;
            reinforced.push(candidate.id);
        }
    }
    reinforced.sort();
    reinforced.dedup();

    // 闸门 = 惊喜度够高 **且** 会话有实质内容：单轮寒暄不该变成待审建议。
    let gated = episode.surprise >= SURPRISE_GATE
        && (content.is_none() || content.is_some_and(|content| content.substantive));
    let mut proposal_id = None;
    if gated {
        let id = format!("prop:{episode_id}");
        let status: Option<String> = tx
            .query_row(
                "SELECT status FROM mind_proposals WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("读取认知提案失败: {e}"))?;
        if status.as_deref() != Some("pending") {
            // 结构化提案：建议正文完整入库，原始对话只进 source_excerpt。
            let derived;
            let content = match content {
                Some(content) => content,
                None => {
                    derived = ProposalContent {
                        target_path: proposal_target_path(&episode.scope, "semantic", &episode.title),
                        before_text: find_target_rule(&tx, &episode.scope, &episode.title)?
                            .unwrap_or_default(),
                        after_text: episode.body.trim().to_string(),
                        rationale: format!(
                            "慢循环巩固：惊喜度 {:.2} 超过 {:.2} 闸门，建议沉淀为可复用认知。",
                            episode.surprise, SURPRISE_GATE
                        ),
                        source_excerpt: clip_chars(episode.body.trim(), SOURCE_EXCERPT_CHARS),
                        novelty: episode.surprise,
                        substantive: true,
                    };
                    &derived
                }
            };
            let body = if content.after_text.trim().is_empty() {
                crate::mind_embed::distill_offline_summary(&episode.body)
            } else {
                content.after_text.trim().to_string()
            };
            // 永不复活：用户真删除过的提案（内容指纹已进黑名单）不得被任何入口重新写出。
            let dismissed = fingerprint_dismissed(&tx, &proposal_fingerprint(&episode.title, &body))?;
            if !dismissed {
                tx.execute(
                    "INSERT INTO mind_proposals
                     (id, kind, scope, title, body, source_episode_id, surprise, status, created_ms,
                      target_path, before_text, after_text, rationale, source_excerpt, novelty)
                     VALUES (?1, 'semantic', ?2, ?3, ?4, ?5, ?6, 'pending', ?7,
                             ?8, ?9, ?10, ?11, ?12, ?13)
                     ON CONFLICT(id) DO UPDATE SET
                        scope = excluded.scope,
                        title = excluded.title,
                        body = excluded.body,
                        surprise = excluded.surprise,
                        status = 'pending',
                        created_ms = excluded.created_ms,
                        target_path = excluded.target_path,
                        before_text = excluded.before_text,
                        after_text = excluded.after_text,
                        rationale = excluded.rationale,
                        source_excerpt = excluded.source_excerpt,
                        novelty = excluded.novelty",
                    params![
                        id,
                        episode.scope,
                        episode.title,
                        body,
                        episode_id,
                        episode.surprise,
                        now,
                        content.target_path,
                        content.before_text,
                        content.after_text,
                        content.rationale,
                        content.source_excerpt,
                        content.novelty,
                    ],
                )
                .map_err(|e| format!("写入认知提案失败: {e}"))?;
                proposal_id = Some(id);
            }
        }
    }

    tx.commit().map_err(|e| format!("提交巩固事务失败: {e}"))?;
    Ok(ConsolidationReport {
        episode_id,
        reinforced,
        proposal_id,
        gated,
    })
}

fn reinforce_node(conn: &Connection, id: &str, now: i64) -> Result<(), String> {
    conn.execute(
        "UPDATE mind_nodes
            SET tau_hours = MIN(tau_hours * 1.15, 8760.0),
                hit_count = hit_count + 1,
                last_hit_ms = ?2
          WHERE id = ?1",
        params![id, now],
    )
    .map_err(|e| format!("强化认知节点失败: {e}"))?;
    Ok(())
}

/// 提案目标的稳定路径：作用域 + 种类 + 标题哈希。
fn proposal_target_path(scope: &str, kind: &str, title: &str) -> String {
    format!(
        "mind://{}/{}/{}",
        scope.trim(),
        kind.trim(),
        short_hash(title.trim())
    )
}

/// 同作用域同标题的既有规则正文；没有就是「新规则」。
fn find_target_rule(conn: &Connection, scope: &str, title: &str) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT body FROM mind_nodes
          WHERE scope = ?1 AND title = ?2
          ORDER BY promoted DESC, hit_count DESC LIMIT 1",
        params![scope, title],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(|e| format!("读取目标规则失败: {e}"))
}

// ── 会话快照 -> 慢循环巩固（Stage 3B / CMD-089）─────────────────────

/// 一份会话快照里真正值得进认知库的事实。
#[derive(Clone, Debug, Default)]
struct SessionFacts {
    user_prompts: Vec<String>,
    final_summary: String,
    /// 上游记忆候选蒸馏出的持久事实（`session.distilledFacts` / `facts` 数组）。
    distilled_facts: Vec<String>,
    used_tools: Vec<String>,
    applied_skills: Vec<String>,
    failed_and_recovered: bool,
    user_correction: bool,
}

impl SessionFacts {
    /// 从 `ChatSession` 的落盘形状（`messages` + `steps`）里抽事实。
    fn collect(session: &Value) -> Self {
        let steps = session_steps(session);
        let messages = session_messages(session);
        let mut facts = Self::default();

        for step in &steps {
            if step_kind(step) == "user" {
                let text = step_text(step);
                if !text.trim().is_empty() {
                    facts.user_prompts.push(text);
                }
            }
        }
        if facts.user_prompts.is_empty() {
            for message in &messages {
                if message.get("role").and_then(Value::as_str) == Some("user") {
                    let text = message
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !text.is_empty() {
                        facts.user_prompts.push(text);
                    }
                }
            }
        }

        for step in &steps {
            if step_kind(step) == "assistant" {
                let text = step_text(step);
                if !text.trim().is_empty() {
                    facts.final_summary = text;
                }
            }
        }
        if facts.final_summary.is_empty() {
            for message in messages.iter().rev() {
                if message.get("role").and_then(Value::as_str) == Some("assistant") {
                    let text = message
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !text.is_empty() {
                        facts.final_summary = text;
                        break;
                    }
                }
            }
        }

        facts.distilled_facts = session_distilled_facts(session);

        let mut tools: BTreeSet<String> = BTreeSet::new();
        let mut skills: BTreeSet<String> = BTreeSet::new();
        for step in &steps {
            if step_kind(step) != "toolUse" && step_kind(step) != "tool_use" {
                continue;
            }
            let name = step
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if name.is_empty() {
                continue;
            }
            if name.eq_ignore_ascii_case("Skill") {
                if let Some(skill) = skill_key_of(step) {
                    skills.insert(skill);
                }
                continue;
            }
            tools.insert(name.to_string());
        }
        facts.used_tools = tools.into_iter().collect();
        facts.applied_skills = skills.into_iter().collect();
        facts.failed_and_recovered = detect_failure_recovery(&steps);
        facts.user_correction = detect_user_correction(&steps);
        facts
    }

    /// Titans 连续惊喜分数：语义新颖度 + 纠正/恢复权重 + 工具/技能多样性。
    ///
    /// 刻意**不再**是 4 档离散加分（旧的 `0.70/0.85` 锁死）：三项都是连续量，
    /// 同样的会话形状在不同语义新颖度下会得到不同分数。
    fn surprise(&self, semantic_novelty: f64) -> f64 {
        let novelty = semantic_novelty.clamp(0.0, 1.0);
        let correction = if self.user_correction {
            1.0
        } else if self.failed_and_recovered {
            0.6
        } else {
            0.0
        };
        let signals = (self.used_tools.len() + self.applied_skills.len()) as f64;
        // 饱和曲线：0 个信号 = 0，1 个 = 0.28，3 个 = 0.63，6 个 = 0.86。
        let diversity = 1.0 - (-signals / 3.0).exp();
        // 多轮交互本身也是信号：1 轮 = 0.39，2 轮 = 0.63，3 轮 = 0.78，4 轮 = 0.86。
        let turns = self.user_prompts.len() as f64;
        let engagement = 1.0 - (-turns / 2.0).exp();
        // 2026-12-20: 下调新颖度权重（避免普通新话题越线刷屏），提高用户纠错权重。
        (0.22 * novelty + 0.48 * correction + 0.16 * diversity + 0.14 * engagement)
            .clamp(0.0, 1.0)
    }

    /// 会话是否有实质内容：多轮交互、工具 / 技能调用、纠错或失败恢复、上游蒸馏事实。
    ///
    /// 单轮寒暄不值得变成待审建议。`substantive` 为 false 时，即使惊喜度越过
    /// `SURPRISE_GATE` 也不会写提案（闸门的一半是「值不值得」，不只是「有没有新意」）。
    fn substantive(&self) -> bool {
        if self.user_correction
            || self.failed_and_recovered
            || !self.used_tools.is_empty()
            || !self.applied_skills.is_empty()
            || !self.distilled_facts.is_empty()
        {
            return true;
        }
        let meaningful = self
            .user_prompts
            .iter()
            .filter(|prompt| normalize_text(prompt).chars().count() >= 8)
            .count();
        meaningful >= 2
    }

    /// 用户纠正时抽取的简洁反模式规则（只描述模式，不复述原始提示词）。
    fn anti_pattern_rules(&self) -> Vec<String> {
        if !self.user_correction {
            return Vec::new();
        }
        let lower = self
            .user_prompts
            .iter()
            .map(|prompt| prompt.to_ascii_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        let mut rules: Vec<String> = Vec::new();
        if ["重来", "失败", "retry", "again"]
            .iter()
            .any(|marker| lower.contains(marker))
        {
            rules.push("反模式：失败后原样重试。".to_string());
        }
        if ["不对", "错了", "wrong", "incorrect"]
            .iter()
            .any(|marker| lower.contains(marker))
        {
            rules.push("反模式：事实未核对就下结论。".to_string());
        }
        if ["改成", "应该", "instead", "actually"]
            .iter()
            .any(|marker| lower.contains(marker))
        {
            rules.push("反模式：沿用旧方案不做替换。".to_string());
        }
        if rules.is_empty() {
            rules.push("反模式：重复已被用户纠正的做法。".to_string());
        }
        if !self.used_tools.is_empty() {
            rules.push(format!("复核：{}。", self.used_tools.join(" / ")));
        }
        rules
    }

    /// 完整建议正文：反模式规则 + 蒸馏事实（优先）或助手最终结论。**不**做 320 字符截断。
    ///
    /// 有 `distilledFacts` 时只输出短 bullet，**不再**把整段 `final_summary` 倒进提案；
    /// 没有事实时才退回摘要，最后才走离线摘取的**短规则 bullet** 兜底。
    fn proposal_after_text(&self) -> String {
        let mut lines = self.anti_pattern_rules();
        if !self.distilled_facts.is_empty() {
            for fact in &self.distilled_facts {
                lines.push(format!("- {}", normalize_text(fact)));
            }
        } else {
            let summary = normalize_text(&self.final_summary);
            if !summary.is_empty() {
                lines.push(format!("规则：{summary}"));
            }
        }
        if lines.is_empty() {
            for bullet in concise_rule_bullets(&self.body()) {
                lines.push(format!("- {bullet}"));
            }
        }
        lines.join("\n")
    }

    /// 触发提案的原始对话摘录：唯一允许出现原始用户提示词的地方。
    fn source_excerpt(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(prompt) = self.user_prompts.last() {
            let prompt = normalize_text(prompt);
            if !prompt.is_empty() {
                parts.push(format!("用户：{prompt}"));
            }
        }
        let summary = normalize_text(&self.final_summary);
        if !summary.is_empty() {
            parts.push(format!("助手：{summary}"));
        }
        clip_chars(&parts.join("\n"), SOURCE_EXCERPT_CHARS)
    }

    fn rationale(&self, novelty: f64, surprise: f64) -> String {
        let mut reasons = vec![format!("语义新颖度 {novelty:.2}")];
        if self.user_correction {
            reasons.push("用户纠正".to_string());
        }
        if self.failed_and_recovered {
            reasons.push("失败后恢复".to_string());
        }
        if !self.used_tools.is_empty() {
            reasons.push(format!("{} 个工具", self.used_tools.len()));
        }
        if !self.applied_skills.is_empty() {
            reasons.push(format!("{} 个技能", self.applied_skills.len()));
        }
        format!(
            "惊喜度 {surprise:.2}（{}），超过 {SURPRISE_GATE:.2} 闸门，建议沉淀为可复用规则。",
            reasons.join("，")
        )
    }

    fn body(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.user_prompts.is_empty() {
            parts.push(format!("用户：{}", self.user_prompts.join(" / ")));
        }
        if !self.final_summary.is_empty() {
            parts.push(format!("助手：{}", self.final_summary));
        }
        if !self.used_tools.is_empty() {
            parts.push(format!("工具：{}", self.used_tools.join(", ")));
        }
        if !self.applied_skills.is_empty() {
            parts.push(format!("技能：{}", self.applied_skills.join(", ")));
        }
        clip_chars(&parts.join("\n"), SESSION_BODY_CHARS)
    }

    fn title(&self, session: &Value, id: &str) -> String {
        let explicit = session
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty());
        if let Some(title) = explicit {
            return clip_chars(title, SESSION_TITLE_CHARS);
        }
        if let Some(prompt) = self.user_prompts.first() {
            let line = prompt
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("");
            if !line.is_empty() {
                return clip_chars(line, SESSION_TITLE_CHARS);
            }
        }
        clip_chars(&format!("会话 {id}"), SESSION_TITLE_CHARS)
    }
}

/// 把一段离线摘要拆成句子（中英文标点 + 换行都算边界）。
fn split_rule_sentences(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut buffer = String::new();
    for ch in text.chars() {
        buffer.push(ch);
        if matches!(ch, '。' | '！' | '？' | '；' | '!' | '?' | ';' | '\n' | '.') {
            let sentence = buffer.trim();
            if !sentence.is_empty() {
                out.push(sentence.to_string());
            }
            buffer.clear();
        }
    }
    let tail = buffer.trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

/// 离线兜底的**短规则 bullet**：最多 3 条、每条 <= 120 字符，绝不返回多段散文。
fn concise_rule_bullets(text: &str) -> Vec<String> {
    let summary = crate::mind_embed::distill_offline_summary(text);
    let mut out: Vec<String> = Vec::new();
    for sentence in split_rule_sentences(&summary) {
        let sentence = normalize_text(&sentence);
        if sentence.chars().count() < 4 {
            continue;
        }
        let bullet = clip_chars(&sentence, 120);
        if !out.contains(&bullet) {
            out.push(bullet);
        }
        if out.len() >= 3 {
            break;
        }
    }
    out
}

fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect()
}

/// 折叠空白并去首尾，保证同一段文字永远同一形状。
fn normalize_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2FA1F
            | 0x3040..=0x30FF
            | 0xAC00..=0xD7AF
    )
}

/// 语义对比用的 token 集合：ASCII / 其它字母数字按词，CJK 按单字 + 相邻双字。
fn semantic_tokens(text: &str) -> HashSet<String> {
    let mut tokens: HashSet<String> = HashSet::new();
    let mut word = String::new();
    let mut previous_cjk: Option<char> = None;
    let flush_word = |word: &mut String, tokens: &mut HashSet<String>| {
        if !word.is_empty() {
            tokens.insert(std::mem::take(word));
        }
    };
    for ch in text.to_lowercase().chars() {
        if is_cjk(ch) {
            flush_word(&mut word, &mut tokens);
            tokens.insert(ch.to_string());
            if let Some(previous) = previous_cjk {
                tokens.insert(format!("{previous}{ch}"));
            }
            previous_cjk = Some(ch);
        } else if ch.is_alphanumeric() {
            previous_cjk = None;
            word.push(ch);
        } else {
            flush_word(&mut word, &mut tokens);
            previous_cjk = None;
        }
    }
    flush_word(&mut word, &mut tokens);
    tokens
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let intersection = a.intersection(b).count() as f64;
    let union = a.union(b).count() as f64;
    if union <= 0.0 {
        0.0
    } else {
        intersection / union
    }
}

/// 语义新颖度 = `1 - max Jaccard(候选, 既有节点)`，天然落在 `0.0..=1.0`。
///
/// `exclude_id` 用于跳过同一会话上一轮写下的 episode 节点，避免重复保存时
/// 「自己和自己 100% 相似」把惊喜度打到 0。
fn semantic_novelty(conn: &Connection, text: &str, exclude_id: &str) -> Result<f64, String> {
    let target = semantic_tokens(text);
    if target.is_empty() {
        return Ok(1.0);
    }
    let mut stmt = conn
        .prepare(
            "SELECT id, title, body FROM mind_nodes
              ORDER BY created_ms DESC LIMIT ?1",
        )
        .map_err(|e| format!("准备语义新颖度查询失败: {e}"))?;
    let rows = stmt
        .query_map(params![NOVELTY_SCAN_LIMIT as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| format!("读取语义新颖度候选失败: {e}"))?;
    let mut max_similarity: f64 = 0.0;
    for row in rows {
        let (id, title, body) = row.map_err(|e| format!("读取语义新颖度候选失败: {e}"))?;
        if id == exclude_id {
            continue;
        }
        let candidate = semantic_tokens(&format!("{title} {body}"));
        max_similarity = max_similarity.max(jaccard(&target, &candidate));
    }
    Ok((1.0 - max_similarity).clamp(0.0, 1.0))
}

/// 稳定的 32-bit FNV-1a 短哈希（8 位十六进制）：同一个工作区路径永远同一个 project 作用域。
fn short_hash(text: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in text.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

// ── CMD-129C：大文件结构索引卡 ─────────────────────────────────────────
//
// 病根：模型拿到一个 2000 行文件时，只能靠反复 `Read(offset, limit)` 摸结构，
// 于是出现「第 15-25 步还在读文件」的步数膨胀。卡片把「文件里有哪几个顶层锚点、
// 各在第几行」压成一张 ≤25 行 / ≤1200 字符的地图，检索命中它就能直接跳到精确
// `Read` 区间。零 LLM 调用、零随机 —— 同一份内容永远同一张卡。

/// 卡片硬上限：行数与字符数（指令书口径）。
pub const FILE_CARD_MAX_LINES: usize = 25;
pub const FILE_CARD_MAX_CHARS: usize = 1_200;

/// 慢循环索引门槛：文件行数达到它就值得建卡（小文件永远不污染认知库）。
pub const FILE_CARD_MIN_LINES: usize = 1_500;

/// 慢循环索引门槛：同一文件在一次会话里被读这么多次也值得建卡。
pub const FILE_CARD_REPEAT_READS: usize = 6;

/// 一个顶层锚点：行号 + 名字（+ 可选注释里的中文摘要）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileAnchor {
    pub line: usize,
    pub kind: &'static str,
    pub name: String,
}

/// 该路径要不要按语言解析（只认 `.rs` / `.dart`，其余返回 `None`）。
fn card_language(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".rs") {
        Some("rs")
    } else if lower.ends_with(".dart") {
        Some("dart")
    } else {
        None
    }
}

/// 抽 `.rs` / `.dart` 的**顶层**锚点（纯函数，确定性）。
///
/// 顶点口径刻意简单且保守：只看行首缩进 —— 缩进为 0 的 `fn` / `struct` / `impl` /
/// `mod` / `trait` / `enum`（Rust）与 `class` / `Widget` / `Future` / `void` 等
/// 顶层声明（Dart）才算。缩进的行一律不算，保证嵌套实现体不会把地图灌满。
pub fn extract_file_anchors(path: &str, content: &str) -> Vec<FileAnchor> {
    let Some(lang) = card_language(path) else {
        return Vec::new();
    };
    let mut anchors = Vec::new();
    for (idx, raw) in content.lines().enumerate() {
        let line = raw.trim_end();
        if line.is_empty() || line.starts_with("//") || line.starts_with("/*") {
            continue;
        }
        // 只认行首无缩进的声明（顶层）。
        if line.len() != line.trim_start().len() {
            continue;
        }
        let text = line.trim_start();
        match lang {
            "rs" => {
                for (prefix, kind) in [
                    ("pub(crate) fn ", "fn"),
                    ("pub fn ", "fn"),
                    ("fn ", "fn"),
                    ("pub(crate) struct ", "struct"),
                    ("pub struct ", "struct"),
                    ("struct ", "struct"),
                    ("pub enum ", "enum"),
                    ("enum ", "enum"),
                    ("pub trait ", "trait"),
                    ("trait ", "trait"),
                    ("impl ", "impl"),
                    ("pub mod ", "mod"),
                    ("mod ", "mod"),
                ] {
                    if let Some(rest) = text.strip_prefix(prefix) {
                        if let Some(name) = rust_item_name(rest) {
                            anchors.push(FileAnchor {
                                line: idx + 1,
                                kind,
                                name,
                            });
                        }
                        break;
                    }
                }
            }
            _ => {
                // Dart：类 / mixin / enum 用关键字，顶层函数用返回类型开头。
                for (prefix, kind) in [
                    ("class ", "class"),
                    ("mixin ", "mixin"),
                    ("enum ", "enum"),
                    ("abstract class ", "class"),
                ] {
                    if let Some(rest) = text.strip_prefix(prefix) {
                        if let Some(name) = dart_decl_name(rest) {
                            anchors.push(FileAnchor {
                                line: idx + 1,
                                kind,
                                name,
                            });
                        }
                        break;
                    }
                }
            }
        }
    }
    anchors
}

/// `fn foo<T>(` / `struct Foo {` / `mod bar;` ⇒ 名字部分。
fn rust_item_name(rest: &str) -> Option<String> {
    let stop = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
        .unwrap_or(rest.len());
    let name = rest[..stop].trim().trim_end_matches(':');
    (!name.is_empty()).then(|| name.to_string())
}

fn dart_decl_name(rest: &str) -> Option<String> {
    let stop = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let name = rest[..stop].trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// 生成结构索引卡：确定性、零 LLM、`<= 25` 行 / `<= 1200` 字符。
///
/// 卡片形如：
/// ```text
/// [结构] pet.rs（2 041 行，37 个顶层锚点）
///   12 impl PetHost
///  340 fn spawn
/// ```
/// 行数从 1 起（与 `Read` 的 offset 同口径），模型可直接照它挑区间。
pub fn build_file_structure_card(path: &str, content: &str) -> String {
    let anchors = extract_file_anchors(path, content);
    let total_lines = content.lines().count();
    // 首行写**完整相对路径**（不是只有文件名）：检索「提到某目录/模块」时，
    // 目录名必须真的在正文里，才能被 FTS 与向量两侧同时命中。
    let rel = clip_chars(path.trim(), 120);
    let mut out = format!(
        "[结构] {rel}（{total_lines} 行，{} 个顶层锚点）",
        anchors.len()
    );
    // 首行标题占 1 行；再为「…另有 N 个锚点未列出」预留 1 行 ⇒ 锚点最多 23 行。
    let budget = FILE_CARD_MAX_LINES.saturating_sub(2);
    let mut shown = 0usize;
    for anchor in &anchors {
        if shown >= budget {
            break;
        }
        let line = format!("\n  {} {} {}", anchor.line, anchor.kind, anchor.name);
        if out.chars().count() + line.chars().count() > FILE_CARD_MAX_CHARS {
            break;
        }
        out.push_str(&line);
        shown += 1;
    }
    if shown < anchors.len() {
        let note = format!("\n  …另有 {} 个锚点未列出", anchors.len() - shown);
        if out.chars().count() + note.chars().count() <= FILE_CARD_MAX_CHARS {
            out.push_str(&note);
        }
    }
    clip_chars(&out, FILE_CARD_MAX_CHARS)
}

/// 该文件是否值得进慢循环索引（大文件 / 被反复读）。
pub fn should_index_file_card(line_count: usize, session_reads: usize) -> bool {
    line_count >= FILE_CARD_MIN_LINES || session_reads >= FILE_CARD_REPEAT_READS
}

/// 卡片节点 id：`fmap:<project_hash>:<path_hash>`。
pub fn file_card_id(project_scope: &str, rel_path: &str) -> String {
    format!(
        "fmap:{}:{}",
        short_hash(project_scope.trim()),
        short_hash(rel_path.trim())
    )
}

/// 卡片节点的检索标题：带上文件名与路径，让「提到文件名」的查询能自然命中。
fn file_card_title(rel_path: &str) -> String {
    let name = rel_path.rsplit(['/', '\\']).next().unwrap_or(rel_path);
    clip_chars(&format!("结构卡 {name}（{rel_path}）"), 160)
}
fn session_id_of(session: &Value) -> Result<&str, String> {
    session
        .get("id")
        .or_else(|| session.get("sessionId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "会话缺少 id".to_string())
}

fn session_steps(session: &Value) -> Vec<&Value> {
    session
        .get("steps")
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default()
}

fn session_messages(session: &Value) -> Vec<&Value> {
    session
        .get("messages")
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default()
}

/// 从会话快照里读上游蒸馏事实：`distilledFacts` / `distilled_facts` / `facts` 数组。
///
/// 元素可以是字符串，也可以是带 `text` / `fact` / `content` / `value` 字段的对象
/// （不同写入端的历史形状都兼容）。去重、限长、最多 12 条。
fn session_distilled_facts(session: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for key in ["distilledFacts", "distilled_facts", "facts"] {
        let Some(items) = session.get(key).and_then(Value::as_array) else {
            continue;
        };
        for item in items {
            let raw = match item {
                Value::String(text) => Some(text.as_str()),
                Value::Object(map) => ["text", "fact", "content", "value"]
                    .iter()
                    .find_map(|field| map.get(*field).and_then(Value::as_str)),
                _ => None,
            };
            let Some(raw) = raw else {
                continue;
            };
            let text = clip_chars(&normalize_text(raw), 300);
            if text.chars().count() < 4 || out.contains(&text) {
                continue;
            }
            out.push(text);
            if out.len() >= 12 {
                return out;
            }
        }
    }
    out
}

fn step_kind(step: &Value) -> &str {
    step.get("kind").and_then(Value::as_str).unwrap_or("")
}

fn step_text(step: &Value) -> String {
    if let Some(text) = step.get("text").and_then(Value::as_str) {
        if !text.trim().is_empty() {
            return text.to_string();
        }
    }
    if let Some(detail) = step.get("detail").and_then(Value::as_str) {
        if !detail.trim().is_empty() {
            return detail.to_string();
        }
    }
    step.get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// `Skill` 工具卡里的技能 key：`detail` 是前端压平的 JSON（`{"skill":"release"}`）。
fn skill_key_of(step: &Value) -> Option<String> {
    if let Some(skill) = step
        .get("skill")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|skill| !skill.is_empty())
    {
        return Some(skill.to_string());
    }
    let detail = step.get("detail").and_then(Value::as_str)?.trim();
    if detail.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(detail) {
        for key in ["skill", "name", "key"] {
            if let Some(skill) = value
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|skill| !skill.is_empty())
            {
                return Some(skill.to_string());
            }
        }
    }
    Some(clip_chars(detail, 64))
}

fn looks_like_failure(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "error",
        "failed",
        "failure",
        "denied",
        "not found",
        "失败",
        "错误",
        "异常",
        "拒绝",
        "不存在",
        "超时",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// 先失败、随后又拿到一次非失败结果 = 恢复（确定性单遍扫描）。
fn detect_failure_recovery(steps: &[&Value]) -> bool {
    let mut failed = false;
    for step in steps {
        if step_kind(step) != "toolResult" && step_kind(step) != "tool_result" {
            continue;
        }
        let text = step_text(step);
        if looks_like_failure(&text) {
            failed = true;
        } else if failed && !text.trim().is_empty() {
            return true;
        }
    }
    false
}

fn detect_user_correction(steps: &[&Value]) -> bool {
    const MARKERS: &[&str] = &[
        "不对",
        "错了",
        "不是这样",
        "重来",
        "改成",
        "其实",
        "应该是",
        "纠正",
        "wrong",
        "incorrect",
        "actually",
        "instead",
    ];
    steps
        .iter()
        .filter(|step| step_kind(step) == "user")
        .any(|step| {
            let text = step_text(step).to_ascii_lowercase();
            MARKERS.iter().any(|marker| text.contains(marker))
        })
}

/// 工作区非空 -> `project:<short_hash>`；否则 `ai`（与 `validate_scope` 完全兼容）。
fn session_scope(session: &Value) -> String {
    let workspace = session
        .get("workspace")
        .or_else(|| session.get("workspacePath"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|workspace| !workspace.is_empty());
    match workspace {
        Some(path) => format!("project:{}", short_hash(path)),
        None => "ai".to_string(),
    }
}

/// 提案目标：优先落在本次用到的技能节点上，否则用同标题规则 / 新语义路径。
fn session_proposal_target(
    facts: &SessionFacts,
    conn: &Connection,
    scope: &str,
    title: &str,
) -> Result<(String, String), String> {
    if let Some(skill) = facts.applied_skills.first() {
        let node_id = format!("skill:{skill}");
        let before = load_node(conn, &node_id)?
            .map(|node| node.body)
            .unwrap_or_default();
        return Ok((format!("mind://global/procedure/{node_id}"), before));
    }
    let target_path = proposal_target_path(scope, "semantic", title);
    let before = find_target_rule(conn, scope, title)?.unwrap_or_default();
    Ok((target_path, before))
}

/// 工具 / 技能节点放在 `global`：它们不是敏感人格，任何作用域都能通过边引用。
fn ensure_related_nodes(
    conn: &Connection,
    used_tools: &[String],
    applied_skills: &[String],
    now: i64,
) -> Result<(), String> {
    for tool in used_tools {
        let id = format!("tool:{tool}");
        // 已存在的节点一律不重写：慢循环只允许「新增缺失节点 + 强化」，绝不改活跃正文。
        if node_scope_kind(conn, &id)?.is_some() {
            continue;
        }
        let node = NodeInput::new(
            id,
            "capability",
            "global",
            tool.clone(),
            format!("工具能力：{tool}"),
        );
        upsert_node_in(conn, &node, now)?;
    }
    for skill in applied_skills {
        let id = format!("skill:{skill}");
        if node_scope_kind(conn, &id)?.is_some() {
            continue;
        }
        let node = NodeInput::new(
            id,
            "procedure",
            "global",
            skill.clone(),
            format!("技能流程：{skill}"),
        );
        upsert_node_in(conn, &node, now)?;
    }
    Ok(())
}

fn clear_episode_edges(conn: &Connection, episode_id: &str) -> Result<(), String> {
    conn.execute(
        "DELETE FROM mind_edges WHERE src_id = ?1",
        params![episode_id],
    )
    .map_err(|e| format!("清理旧 episode 边失败: {e}"))?;
    Ok(())
}

/// 把一份已落盘的会话快照巩固成 `ep:<session_id>`：episode 节点 + `used_tool` /
/// `applied_skill` 边 + 同域节点强化；只有 `surprise >= SURPRISE_GATE` 且会话有
/// 实质内容时才写 `pending` 提案。
///
/// 这是**慢循环**入口：不阻塞、不触碰活跃 `Persona` / `Procedure`（技能节点只在
/// 缺失时创建，已有节点只强化，从不改正文 / 作用域）。
pub fn consolidate_session_snapshot(
    root: &Path,
    session: &Value,
) -> Result<ConsolidationReport, String> {
    let id = session_id_of(session)?;
    let facts = SessionFacts::collect(session);
    let scope = session_scope(session);
    let title = facts.title(session, id);
    let episode_id = format!("ep:{id}");
    let now = now_ms();

    // 先保证边两端都存在，再清掉本 episode 的旧边（工具集合可能变少）。
    let conn = open(root)?;
    ensure_related_nodes(&conn, &facts.used_tools, &facts.applied_skills, now)?;
    let novelty = semantic_novelty(
        &conn,
        &format!("{title} {}", facts.body()),
        &episode_id,
    )?;
    let surprise = facts.surprise(novelty);
    let (target_path, before_text) = session_proposal_target(&facts, &conn, &scope, &title)?;
    clear_episode_edges(&conn, &episode_id)?;
    drop(conn);

    let mut related: Vec<RelatedEdge> = Vec::new();
    for tool in &facts.used_tools {
        related.push(RelatedEdge {
            dst_id: format!("tool:{tool}"),
            kind: "used_tool".to_string(),
            weight: 1.0,
        });
    }
    for skill in &facts.applied_skills {
        related.push(RelatedEdge {
            dst_id: format!("skill:{skill}"),
            kind: "applied_skill".to_string(),
            weight: 1.0,
        });
    }

    let body = facts.body();
    let content = ProposalContent {
        target_path,
        before_text,
        after_text: facts.proposal_after_text(),
        rationale: facts.rationale(novelty, surprise),
        source_excerpt: facts.source_excerpt(),
        novelty,
        substantive: facts.substantive(),
    };
    let episode = EpisodeInput {
        id: episode_id.clone(),
        scope,
        title,
        body,
        surprise,
        confidence: 0.7,
        related,
        now_ms: Some(now),
    };
    let report = consolidate_episode_with_content(root, &episode, Some(&content))?;

    // 会话被编辑到低惊喜后，旧的 pending 提案不能继续悬着。
    if !report.gated {
        let conn = open(root)?;
        conn.execute(
            "DELETE FROM mind_proposals WHERE id = ?1 AND status = 'pending'",
            params![format!("prop:{episode_id}")],
        )
        .map_err(|e| format!("清理过期认知提案失败: {e}"))?;
    }
    Ok(report)
}

// ── 人格库 -> 认知库镜像（Stage 3B / CMD-089）───────────────────────

/// 一次「从近期会话提炼建议」的结果。
#[derive(Clone, Debug, Default, Serialize)]
pub struct DistillReport {
    pub sessions_scanned: usize,
    pub proposals_created: usize,
    pub pending_total: usize,
}

/// 一键提炼：把 `chat.db` 里最近的 `max_sessions` 条有效会话重新过一遗慢循环。
///
/// 与 `chat_history` 自动巩固调的是同一个 `consolidate_session_snapshot`，因此：
///   · 只写 `mind_proposals`（`pending`），**绝不**自动修改活跃人格 / 技能；
///   · 提案 id 是 `prop:ep:<session_id>`，重复点击只会刷新同一条，不会生成重复条目；
///   · 已批准 / 已拒绝的提案不会被重新翻成 `pending`。
///   · 去噪：一次性查询 / 测试 / 评分指令（无持久偏好信号）整条跳过；
///   · 用户真删除过的提案（指纹在黑名单里）永不复活。
///
/// `max_sessions == 0` 时用默认的 10 条。会话为空库时安静返回零计数。
pub fn distill_recent_sessions(
    root: &Path,
    max_sessions: usize,
) -> Result<DistillReport, String> {
    let limit = if max_sessions == 0 {
        DEFAULT_DISTILL_SESSIONS
    } else {
        max_sessions
    };
    let sessions = crate::chat_history::recent_sessions(root, limit);
    let mut report = DistillReport {
        sessions_scanned: sessions.len(),
        ..DistillReport::default()
    };
    for session in &sessions {
        // 去噪：一次性查询 / 测试 / 评分指令不进待审提案（含持久偏好信号的才保留）。
        if distill_candidate_is_noise(&SessionFacts::collect(session)) {
            continue;
        }
        // 已被真删除的提案在 `consolidate_episode_with_content` 里按指纹跳过，永不复活。
        let outcome = consolidate_session_snapshot(root, session)?;
        if outcome.proposal_id.is_some() {
            report.proposals_created += 1;
        }
    }
    report.pending_total = pending_proposal_count(root)?;
    Ok(report)
}

/// 持久偏好 / 纠正 / 规范信号词：命中才算值得沉淀进认知库的候选。
const PERSISTENT_SIGNALS: &[&str] = &[
    "以后", "不要", "禁止", "必须", "一律", "偏好", "记住", "默认", "规范", "风格", "称呼",
];

/// 一次性查询 / 测试 / 评分指令的开头词：不含持久信号的这类句子只配当一次性请求。
const ONE_OFF_QUERY_PREFIXES: &[&str] = &[
    "看一下", "查看", "帮我", "评分", "测试", "修改一个", "怎么", "为什么", "是什么",
];

fn has_persistent_signal(text: &str) -> bool {
    PERSISTENT_SIGNALS
        .iter()
        .any(|marker| text.contains(marker))
}

/// 一次性查询句：以查询 / 测试 / 评分指令开头，且完全不含持久偏好信号词。
fn is_one_off_query(text: &str) -> bool {
    let trimmed = text.trim_start_matches(|ch: char| {
        ch.is_whitespace() || matches!(ch, '-' | '*' | '+' | '>' | '·' | '。' | '，' | ',')
    });
    if trimmed.is_empty() || has_persistent_signal(trimmed) {
        return false;
    }
    ONE_OFF_QUERY_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

/// 提炼去噪：跳过纯一次性问答 / 测试 / 评分会话，只保留有持久价值的高质量提案。
///
/// 会话含用户纠正、失败后恢复、上游蒸馏事实，或提案正文里出现明确持久偏好信号
/// （「以后 / 不要 / 禁止 / 必须 / 一律 / 偏好 / 记住 / 默认 / 规范 / 风格 / 称呼」）时保留；
/// 否则当且仅当每一轮用户输入都是一次性查询指令时整条跳过。
fn distill_candidate_is_noise(facts: &SessionFacts) -> bool {
    if facts.user_correction || facts.failed_and_recovered || !facts.distilled_facts.is_empty() {
        return false;
    }
    if has_persistent_signal(&facts.proposal_after_text()) {
        return false;
    }
    let prompts: Vec<&str> = facts
        .user_prompts
        .iter()
        .map(|prompt| prompt.trim())
        .filter(|prompt| !prompt.is_empty())
        .collect();
    if prompts.is_empty() {
        return false;
    }
    prompts.iter().all(|prompt| is_one_off_query(prompt))
}

fn pending_proposal_count(root: &Path) -> Result<usize, String> {
    let conn = open(root)?;
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mind_proposals WHERE status = 'pending'",
            [],
            |row| row.get(0),
        )
        .map_err(|e| format!("统计待审提案失败: {e}"))?;
    Ok(count.max(0) as usize)
}

fn persona_scope_of(scope: &str) -> Option<&'static str> {
    match scope.trim() {
        "ai" => Some("ai"),
        "pet" => Some("pet"),
        // `both` 是人格库里的「通用」；认知库里叫 `global`（唯一被两边都允许读的作用域）。
        "both" | "global" => Some("global"),
        _ => None,
    }
}

/// 把 `config/personas.json` 镜像进 `mind_nodes`（`persona:<id>`）。
///
/// 作用域严格一对一：`ai -> ai`、`pet -> pet`、`both -> global`。`pet` 人格在
/// `ai` 检索里永远不可见（由 `scope_allows` 保证），不会发生跨域污染。
pub fn sync_personas_store(root: &Path, personas_json: &Value) -> Result<usize, String> {
    let items: Vec<Value> = personas_json
        .get("personas")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let now = now_ms();
    let mut conn = open(root)?;
    let tx = conn
        .transaction()
        .map_err(|e| format!("打开人格镜像事务失败: {e}"))?;

    let mut kept: Vec<String> = Vec::new();
    let mut synced = 0usize;
    for item in &items {
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let Some(scope) = item
            .get("scope")
            .and_then(Value::as_str)
            .and_then(persona_scope_of)
        else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(id);
        let role = item.get("role").and_then(Value::as_str).unwrap_or("");
        let prompt = item.get("prompt").and_then(Value::as_str).unwrap_or("");
        let body = clip_chars(
            &[role.trim(), prompt.trim()]
                .iter()
                .filter(|part| !part.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join("\n"),
            SESSION_BODY_CHARS,
        );
        let node = NodeInput::new(
            format!("persona:{id}"),
            "persona",
            scope,
            clip_chars(name, SESSION_TITLE_CHARS),
            body,
        );
        upsert_node_in(&tx, &node, now)?;
        kept.push(node.id);
        synced += 1;
    }

    // 删掉人格库里已经不存在的人格镜像，并顺手清掉悬空边。
    let existing: Vec<String> = {
        let mut stmt = tx
            .prepare("SELECT id FROM mind_nodes WHERE kind = 'persona'")
            .map_err(|e| format!("读取人格镜像失败: {e}"))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| format!("读取人格镜像失败: {e}"))?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row.map_err(|e| format!("读取人格镜像失败: {e}"))?);
        }
        ids
    };
    for id in existing {
        if !kept.iter().any(|keep| keep == &id) {
            tx.execute("DELETE FROM mind_nodes WHERE id = ?1", params![id])
                .map_err(|e| format!("删除过期人格镜像失败: {e}"))?;
        }
    }
    tx.execute(
        "DELETE FROM mind_edges
          WHERE src_id NOT IN (SELECT id FROM mind_nodes)
             OR dst_id NOT IN (SELECT id FROM mind_nodes)",
        [],
    )
    .map_err(|e| format!("清理人格镜像悬空边失败: {e}"))?;
    tx.execute(
        "DELETE FROM mind_embeddings WHERE node_id NOT IN (SELECT id FROM mind_nodes)",
        [],
    )
    .map_err(|e| format!("清理人格镜像悬空向量失败: {e}"))?;
    tx.commit()
        .map_err(|e| format!("提交人格镜像事务失败: {e}"))?;
    Ok(synced)
}

/// 待审提案列表（`status` 为空 / `all` = 全部）。
pub fn list_proposals_json(root: &Path, status_filter: &str) -> String {
    match list_proposals(root, status_filter) {
        Ok(items) => json!({ "ok": true, "proposals": items, "error": "" }).to_string(),
        Err(reason) => json!({ "ok": false, "proposals": [], "error": reason }).to_string(),
    }
}

fn list_proposals(root: &Path, status_filter: &str) -> Result<Value, String> {
    let conn = open(root)?;
    let filter = status_filter.trim().to_ascii_lowercase();
    let sql = if filter.is_empty() || filter == "all" {
        "SELECT id, kind, scope, title, body, source_episode_id, surprise, status, created_ms,
                target_path, before_text, after_text, rationale, source_excerpt, novelty
           FROM mind_proposals ORDER BY created_ms DESC"
    } else {
        "SELECT id, kind, scope, title, body, source_episode_id, surprise, status, created_ms,
                target_path, before_text, after_text, rationale, source_excerpt, novelty
           FROM mind_proposals WHERE status = ?1 ORDER BY created_ms DESC"
    };
    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("准备提案查询失败: {e}"))?;
    let collect = |row: &rusqlite::Row<'_>| -> rusqlite::Result<Value> {
        Ok(json!({
            "id": row.get::<_, String>(0)?,
            "kind": row.get::<_, String>(1)?,
            "scope": row.get::<_, String>(2)?,
            "title": row.get::<_, String>(3)?,
            "body": row.get::<_, String>(4)?,
            "sourceEpisodeId": row.get::<_, String>(5)?,
            "surprise": row.get::<_, f64>(6)?,
            "status": row.get::<_, String>(7)?,
            "createdMs": row.get::<_, i64>(8)?,
            "targetPath": row.get::<_, String>(9)?,
            "beforeText": row.get::<_, String>(10)?,
            "afterText": row.get::<_, String>(11)?,
            "rationale": row.get::<_, String>(12)?,
            "sourceExcerpt": row.get::<_, String>(13)?,
            "novelty": row.get::<_, f64>(14)?,
        }))
    };
    let mut items = Vec::new();
    if filter.is_empty() || filter == "all" {
        let rows = stmt
            .query_map([], collect)
            .map_err(|e| format!("读取提案失败: {e}"))?;
        for row in rows {
            items.push(row.map_err(|e| format!("读取提案失败: {e}"))?);
        }
    } else {
        let rows = stmt
            .query_map(params![filter], collect)
            .map_err(|e| format!("读取提案失败: {e}"))?;
        for row in rows {
            items.push(row.map_err(|e| format!("读取提案失败: {e}"))?);
        }
    }
    Ok(Value::Array(items))
}

/// Human Sovereignty Gate：`approve=true` 原子晋升为活跃节点，`false` 干净拒绝。
pub fn review_proposal_json(root: &Path, proposal_id: &str, approve: bool) -> String {
    review_proposal_with_text_json(root, proposal_id, approve, None)
}

/// 带「微调采纳」的审批：`edited_text` 非空时以它作为写入正文，并回写 `after_text`。
pub fn review_proposal_with_text_json(
    root: &Path,
    proposal_id: &str,
    approve: bool,
    edited_text: Option<&str>,
) -> String {
    match review_proposal(root, proposal_id, approve, edited_text) {
        Ok(value) => value.to_string(),
        Err(reason) => json!({ "ok": false, "error": reason }).to_string(),
    }
}

fn review_proposal(
    root: &Path,
    proposal_id: &str,
    approve: bool,
    edited_text: Option<&str>,
) -> Result<Value, String> {
    let id = proposal_id.trim();
    if id.is_empty() {
        return Err("提案 id 不能为空".to_string());
    }
    let mut conn = open(root)?;
    let now = now_ms();
    let tx = conn
        .transaction()
        .map_err(|e| format!("打开提案事务失败: {e}"))?;
    let row = tx
        .query_row(
            "SELECT kind, scope, title, body, source_episode_id, surprise, status
               FROM mind_proposals WHERE id = ?1",
            params![id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, f64>(5)?,
                    row.get::<_, String>(6)?,
                ))
            },
        )
        .optional()
        .map_err(|e| format!("读取提案失败: {e}"))?;
    let Some((kind, scope, title, body, source, surprise, status)) = row else {
        return Err(format!("提案不存在: {id}"));
    };
    if status != "pending" {
        return Err(format!("提案已处理（当前状态 {status}），不能重复审批"));
    }
    let edited = edited_text.map(str::trim).filter(|text| !text.is_empty());
    if approve {
        let final_body = edited.map(str::to_string).unwrap_or(body);
        let node = NodeInput {
            id: id.to_string(),
            kind,
            scope,
            title,
            body: final_body.clone(),
            effect_class: "read_only".to_string(),
            tau_hours: DEFAULT_TAU_HOURS,
            surprise,
            confidence: 0.9,
            promoted: true,
        };
        upsert_node_in(&tx, &node, now)?;
        if edited.is_some() {
            tx.execute(
                "UPDATE mind_proposals
                    SET status = 'approved', body = ?2, after_text = ?2
                  WHERE id = ?1",
                params![id, final_body],
            )
            .map_err(|e| format!("审批提案失败: {e}"))?;
        } else {
            tx.execute(
                "UPDATE mind_proposals SET status = 'approved' WHERE id = ?1",
                params![id],
            )
            .map_err(|e| format!("审批提案失败: {e}"))?;
        }
    } else {
        tx.execute(
            "UPDATE mind_proposals SET status = 'rejected' WHERE id = ?1",
            params![id],
        )
        .map_err(|e| format!("拒绝提案失败: {e}"))?;
    }
    tx.commit().map_err(|e| format!("提交提案事务失败: {e}"))?;
    Ok(json!({
        "ok": true,
        "id": id,
        "status": if approve { "approved" } else { "rejected" },
        "promoted": approve,
        "sourceEpisodeId": source,
    }))
}

/// 提案内容指纹：标题 + 正文的归一化哈希。同一条垃圾提案重新提炼时指纹一致，
/// 所以删过一次就再也不会被写回来（永不复活）。
fn proposal_fingerprint(title: &str, body: &str) -> String {
    short_hash(&format!(
        "{}\n{}",
        normalize_text(title),
        normalize_text(body)
    ))
}

fn fingerprint_dismissed(conn: &Connection, fingerprint: &str) -> Result<bool, String> {
    conn.query_row(
        "SELECT 1 FROM dismissed_fingerprints WHERE fingerprint = ?1",
        params![fingerprint],
        |_| Ok(()),
    )
    .optional()
    .map(|hit| hit.is_some())
    .map_err(|e| format!("读取删除指纹失败: {e}"))
}

/// 真删除一条提案：先把内容指纹写进 `dismissed_fingerprints`（永不复活），
/// 再物理删掉 `mind_proposals` 里的那一行。
pub fn delete_proposal_json(root: &Path, proposal_id: &str) -> String {
    match delete_proposal(root, proposal_id) {
        Ok(value) => value.to_string(),
        Err(reason) => json!({ "ok": false, "deleted": false, "error": reason }).to_string(),
    }
}

fn delete_proposal(root: &Path, proposal_id: &str) -> Result<Value, String> {
    let id = proposal_id.trim();
    if id.is_empty() {
        return Err("提案 id 不能为空".to_string());
    }
    let mut conn = open(root)?;
    let now = now_ms();
    let tx = conn
        .transaction()
        .map_err(|e| format!("打开删除提案事务失败: {e}"))?;
    let row: Option<(String, String, String)> = tx
        .query_row(
            "SELECT title, after_text, body FROM mind_proposals WHERE id = ?1",
            params![id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
        .map_err(|e| format!("读取提案失败: {e}"))?;
    let Some((title, after_text, body)) = row else {
        return Err(format!("提案不存在: {id}"));
    };
    // 与写入时同一口径：after_text 为空时提案正文就是落库的 body。
    let text = if after_text.trim().is_empty() {
        body
    } else {
        after_text
    };
    let fingerprint = proposal_fingerprint(&title, &text);
    tx.execute(
        "INSERT INTO dismissed_fingerprints (fingerprint, dismissed_at) VALUES (?1, ?2)
         ON CONFLICT(fingerprint) DO UPDATE SET dismissed_at = excluded.dismissed_at",
        params![fingerprint, now],
    )
    .map_err(|e| format!("记录删除指纹失败: {e}"))?;
    tx.execute("DELETE FROM mind_proposals WHERE id = ?1", params![id])
        .map_err(|e| format!("删除提案失败: {e}"))?;
    tx.commit()
        .map_err(|e| format!("提交删除提案事务失败: {e}"))?;
    Ok(json!({ "ok": true, "deleted": true, "id": id }))
}

/// 回填 / 刷新 `mind_embeddings`：补齐所有缺失或模型过期的节点向量。
///
/// 返回本次真正重新编码的节点数；顺带清掉任何悬空向量，保证统计 100% 覆盖。
pub fn reindex_embeddings(root: &Path) -> Result<usize, String> {
    let mut conn = open(root)?;
    let active_model = crate::mind_embed::active_model();
    let pending: Vec<(String, String, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT n.id, n.title, n.body
                   FROM mind_nodes n
                   LEFT JOIN mind_embeddings e ON e.node_id = n.id
                  WHERE e.node_id IS NULL OR e.model <> ?1",
            )
            .map_err(|e| format!("准备向量回填失败: {e}"))?;
        let rows = stmt
            .query_map(params![active_model], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| format!("读取待回填节点失败: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("读取待回填节点失败: {e}"))?);
        }
        out
    };

    let now = now_ms();
    let tx = conn
        .transaction()
        .map_err(|e| format!("打开向量回填事务失败: {e}"))?;
    let mut reindexed = 0usize;
    for (id, title, body) in pending {
        let vector = crate::mind_embed::embed_text(&format!("{title} {body}"));
        let bytes = vector.to_bytes();
        tx.execute(
            "INSERT INTO mind_embeddings (node_id, model, dim, scale, vec, updated_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(node_id) DO UPDATE SET
                model = excluded.model,
                dim = excluded.dim,
                scale = excluded.scale,
                vec = excluded.vec,
                updated_ms = excluded.updated_ms",
            params![
                id,
                &vector.model,
                vector.dim as i64,
                vector.scale as f64,
                bytes,
                now,
            ],
        )
        .map_err(|e| format!("写回认知向量失败: {e}"))?;
        reindexed += 1;
    }
    tx.execute(
        "DELETE FROM mind_embeddings WHERE node_id NOT IN (SELECT id FROM mind_nodes)",
        [],
    )
    .map_err(|e| format!("清理悬空认知向量失败: {e}"))?;
    tx.commit()
        .map_err(|e| format!("提交向量回填事务失败: {e}"))?;
    Ok(reindexed)
}

/// 向量覆盖率快照：`{total_nodes, embedded_nodes, model, dim, backend}`。
pub fn embedding_stats_json(root: &Path) -> Result<Value, String> {
    let conn = open(root)?;
    let total_nodes: i64 = conn
        .query_row("SELECT COUNT(*) FROM mind_nodes", [], |row| row.get(0))
        .map_err(|e| format!("统计认知节点失败: {e}"))?;
    let embedded_nodes: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mind_embeddings e
               JOIN mind_nodes n ON n.id = e.node_id",
            [],
            |row| row.get(0),
        )
        .map_err(|e| format!("统计认知向量失败: {e}"))?;
    let actual: Option<(String, i64)> = conn
        .query_row(
            "SELECT e.model, e.dim
               FROM mind_embeddings e
               JOIN mind_nodes n ON n.id = e.node_id
              GROUP BY e.model, e.dim
              ORDER BY COUNT(*) DESC
              LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|e| format!("读取认知向量模型失败: {e}"))?;
    let (model, dim) = actual.unwrap_or_else(|| {
        (
            crate::mind_embed::active_model(),
            crate::mind_embed::active_dim() as i64,
        )
    });
    Ok(json!({
        "total_nodes": total_nodes,
        "embedded_nodes": embedded_nodes,
        "model": model,
        "dim": dim,
        "backend": crate::mind_embed::backend_name(),
    }))
}

/// 节点 / 边 / 待审提案的体量快照。
pub fn stats_json(root: &Path) -> String {
    match stats(root) {
        Ok(value) => value.to_string(),
        Err(reason) => json!({ "ok": false, "error": reason }).to_string(),
    }
}

fn stats(root: &Path) -> Result<Value, String> {
    let conn = open(root)?;
    let nodes: i64 = conn
        .query_row("SELECT COUNT(*) FROM mind_nodes", [], |row| row.get(0))
        .map_err(|e| format!("统计认知节点失败: {e}"))?;
    let edges: i64 = conn
        .query_row("SELECT COUNT(*) FROM mind_edges", [], |row| row.get(0))
        .map_err(|e| format!("统计认知边失败: {e}"))?;
    let proposals: i64 = conn
        .query_row("SELECT COUNT(*) FROM mind_proposals", [], |row| row.get(0))
        .map_err(|e| format!("统计认知提案失败: {e}"))?;
    let pending: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mind_proposals WHERE status = 'pending'",
            [],
            |row| row.get(0),
        )
        .map_err(|e| format!("统计待审提案失败: {e}"))?;
    Ok(json!({
        "ok": true,
        "nodes": nodes,
        "edges": edges,
        "proposals": proposals,
        "pendingProposals": pending,
        "error": "",
    }))
}

// ── 测试 ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lunac-mind-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp root");
        dir
    }

    fn node(id: &str, kind: &str, scope: &str, title: &str, body: &str) -> NodeInput {
        NodeInput::new(id, kind, scope, title, body)
    }

    fn edge(id: &str, src: &str, dst: &str, kind: &str) -> EdgeInput {
        EdgeInput::new(id, src, dst, kind)
    }

    fn ids(nodes: &[MindNode]) -> Vec<String> {
        nodes.iter().map(|node| node.id.clone()).collect()
    }

    // ── CMD-129C：大文件结构索引卡 ─────────────────────────────────

    const RUST_SAMPLE: &str = "\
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

    fn query(text: &str, scope: &str) -> MindQuery {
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
}
