//! 认知库的数据契约：常量表（边/节点种类、衰减阈值）与对外的结构体 / 查询参数。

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
pub(super) const DEFAULT_TAU_HOURS: f64 = 168.0;
/// 检索默认最多返回的种子数 / 关联数。
pub(super) const DEFAULT_LIMIT: usize = 8;
/// 一次检索最多捞多少个 FTS / LIKE 候选。
pub(super) const MAX_SEEDS: usize = 512;
/// 会话快照写进 episode body 的最大字符数。
pub(super) const SESSION_BODY_CHARS: usize = 4_000;
/// 会话快照标题的最大字符数。
pub(super) const SESSION_TITLE_CHARS: usize = 120;
/// 一键提炼默认扫描的近期会话数。
pub(super) const DEFAULT_DISTILL_SESSIONS: usize = 10;
/// 向量召回的最低余弦相似度（CMD-095：`sim >= 0.12`）。
pub(super) const VECTOR_SIM_FLOOR: f32 = 0.12;
/// Hybrid RRF 的标准平滑常数。
pub(super) const RRF_K: f32 = 60.0;
/// 提案来源摘录（原始对话片段）的最大字符数。`after_text` 不套用这个上限。
pub(super) const SOURCE_EXCERPT_CHARS: usize = 1_200;
/// 语义新颖度一次最多对比多少个既有节点（按最近创建排序）。
pub(super) const NOVELTY_SCAN_LIMIT: usize = 512;

pub(super) const NODE_COLUMNS: &str = "id, kind, scope, title, body, effect_class, tau_hours, surprise, \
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
pub(super) struct ProposalContent {
    pub(super) target_path: String,
    pub(super) before_text: String,
    pub(super) after_text: String,
    pub(super) rationale: String,
    pub(super) source_excerpt: String,
    pub(super) novelty: f64,
    /// 这次会话是否有实质内容（多轮 / 工具 / 纠错）。`false` 时即使惊喜度越闸也不写提案。
    pub(super) substantive: bool,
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
