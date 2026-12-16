//! Phase 8 · Wave P8-1：系统 B —— 基于记忆与遥测的后端深度自我学习引擎。
//!
//! 目标：把 [`crate::telemetry`] 采集的回合记录，离线提炼成**可审计、可回滚**的
//! 行为策略（`LearnedPolicy`），再按作用域隔离灰度晋升。三条硬边界：
//!
//! 1. **0 模型费用**：[`reflect_from_telemetry`] 是纯 Rust 确定性函数（给定同一份
//!    遥测与同一份已有策略，输出逐字节可复现），不联网、不调模型。
//! 2. **作用域严格隔离**：`PolicyScope::Workspace(hash)` 只影响本工作区，
//!    `Global` 才跨项目；[`frozen_prefix_rules`] 只导出本 `workspace_hash` + `Global`
//!    的 `Active` 策略 —— 绝不跨项目污染。
//! 3. **不破坏 Prompt Cache 前缀**：策略只在**会话初始化时**一次性冻结进前缀
//!    （见 [`frozen_prefix_rules`]，默认上限 [`MAX_FROZEN_PREFIX_RULES`] 条），
//!    运行时绝不往 history / system 里动态追加（`docs/forbidden.md` §禁用 4 第 45 条）。
//!
//! 状态机（灰度晋升 / 自动回滚，自愈闭环）：
//!
//! ```text
//! Shadow ──(positive_trials >= 3 且 negative_trials == 0)──> Active
//! Active ──(negative_trials >= 2 且 observed_avg_ms > baseline_avg_ms * 1.25)──> RolledBack
//! 任意状态 ──(人类主权 approve_policy / rollback_policy)──> Active / RolledBack
//! ```
//!
//! 持久化：[`save_policies`] 临时文件 + `rename` 原子落盘到
//! `<data_root>/config/ai/learned-policies.json`（[`POLICIES_REL_PATH`]）。

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::telemetry::{telemetry_path, TurnTelemetry};

/// 策略账本相对 `data_root` 的落点。
pub const POLICIES_REL_PATH: &str = "config/ai/learned-policies.json";

/// 会话初始化时允许冻结进前缀的规则条数上限（再多就是在烧首轮缓存）。
pub const MAX_FROZEN_PREFIX_RULES: usize = 8;

/// 灰度晋升门槛：连续/累计 3 次正向、0 次负向。
pub const PROMOTE_POSITIVE_TRIALS: u32 = 3;

/// 自动回滚门槛：负向试炼 2 次（且耗时显著恶化）。
pub const ROLLBACK_NEGATIVE_TRIALS: u32 = 2;

/// 「耗时显著恶化」的倍率（`observed > baseline * 1.25`）。
pub const ROLLBACK_LATENCY_FACTOR: f64 = 1.25;

/// 延迟动手：首块写盘（编辑）发生在第 25 轮或更晚。
const LATE_FIRST_EDIT_TURN: u32 = 25;
/// 延迟动手：`no_edit_nudges`（「别只调研，动手」）达到 3 次。
const LATE_NO_EDIT_NUDGES: u32 = 3;
/// 碎步编辑：单回合 `edit_count` 达到 12。
const FRAGMENTED_EDIT_COUNT: u32 = 12;
/// 碎步编辑：`edit_count > apply_patch_count * 3`（合批比例失衡）。
const FRAGMENTED_EDIT_RATIO: u32 = 3;
/// 工具高频报错：单回合 `tool_error_count` 达到 5。
const TOOL_ERROR_THRESHOLD: u32 = 5;
/// 同一工作区至少 2 轮命中，才算「高频」退化（单次偶发不成策）。
const MIN_HITS: u32 = 2;

/// 三类退化的机器可读 trigger（落盘 / 前端稳定键，不随文案改变）。
pub const TRIGGER_LATE_FIRST_EDIT: &str = "late_first_edit";
pub const TRIGGER_FRAGMENTED_EDIT: &str = "fragmented_edit";
pub const TRIGGER_TOOL_ERRORS: &str = "tool_errors";

/// 三类退化提炼出的极简规则文本（纯文字，无 emoji，`docs/forbidden.md` §禁用 2 第 12 条）。
pub const RULE_LATE_FIRST_EDIT: &str = "调研达 20 轮先列修改清单并落盘首块代码";
pub const RULE_FRAGMENTED_EDIT: &str = "同文件多处或跨文件修改强制使用 ApplyPatch 合批";
pub const RULE_TOOL_ERRORS: &str = "修改前先确认命令语法与路径存在，避免重复报错重试";

const TRIGGERS: [&str; 3] = [
    TRIGGER_LATE_FIRST_EDIT,
    TRIGGER_FRAGMENTED_EDIT,
    TRIGGER_TOOL_ERRORS,
];
const RULES: [&str; 3] = [
    RULE_LATE_FIRST_EDIT,
    RULE_FRAGMENTED_EDIT,
    RULE_TOOL_ERRORS,
];

// ─────────────────────────────────────────────────────────────────────────────
// 数据结构
// ─────────────────────────────────────────────────────────────────────────────

/// 策略作用域。`Global` 跨项目生效；`Workspace(hash)` 只在本工作区生效
/// （`hash` 取自 [`crate::telemetry::workspace_hash`]，不回写任何绝对路径）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyScope {
    Global,
    Workspace(String),
}

impl PolicyScope {
    /// 是否适用于给定工作区指纹。
    pub fn applies_to(&self, workspace_hash: &str) -> bool {
        match self {
            PolicyScope::Global => true,
            PolicyScope::Workspace(hash) => !workspace_hash.is_empty() && hash == workspace_hash,
        }
    }

    /// 排序 / 落盘用的稳定键（`Global` 恒排在 `Workspace` 之前）。
    pub fn sort_key(&self) -> (u8, &str) {
        match self {
            PolicyScope::Global => (0, ""),
            PolicyScope::Workspace(hash) => (1, hash.as_str()),
        }
    }
}

/// 策略生命周期状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyState {
    /// 候选观测态：只落账本，不进任何前缀。
    Shadow,
    /// 已生效：可被冻结进会话前缀。
    Active,
    /// 已回滚：指标恶化或人工回滚，永不自动复活（只有人类能再启用）。
    RolledBack,
}

impl PolicyState {
    /// 机器可读键（与 serde 输出一致）。
    pub fn as_str(&self) -> &'static str {
        match self {
            PolicyState::Shadow => "shadow",
            PolicyState::Active => "active",
            PolicyState::RolledBack => "rolled_back",
        }
    }
}

/// 一条学到的行为策略。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LearnedPolicy {
    /// 稳定 id：`<workspace_hash>-<trigger>`（Global 策略用 `global-<trigger>`）。
    pub id: String,
    pub scope: PolicyScope,
    /// 机器可读触发源（[`TRIGGER_LATE_FIRST_EDIT`] 等）。
    pub trigger: String,
    /// 极简规则文本（人类可读，冻结进前缀的就是这一行）。
    pub rule: String,
    pub state: PolicyState,
    /// 命中证据条数（遥测记录里命中该类退化的回合数）。
    pub evidence_count: u32,
    /// 正向试炼次数。
    pub positive_trials: u32,
    /// 负向试炼次数。
    pub negative_trials: u32,
    /// 提炼时的基线耗时（毫秒，平均回合耗时）。
    pub baseline_avg_ms: u64,
    /// 试炼期间的观测耗时（毫秒，滑窗平均）。
    pub observed_avg_ms: u64,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

impl LearnedPolicy {
    /// 试炼次数（正 + 负）。
    fn trials(&self) -> u32 {
        self.positive_trials.saturating_add(self.negative_trials)
    }

    /// 冻结进前缀时的排序键：证据数降序 → 最近更新降序 → id 升序（确定性）。
    fn prefix_rank(&self) -> (std::cmp::Reverse<u32>, std::cmp::Reverse<u64>, &str) {
        (
            std::cmp::Reverse(self.evidence_count),
            std::cmp::Reverse(self.updated_at_ms),
            self.id.as_str(),
        )
    }
}

/// 落盘信封：带版本号，方便以后加字段。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PoliciesFile {
    version: u32,
    policies: Vec<LearnedPolicy>,
}

/// 当前信封版本。
const POLICIES_FILE_VERSION: u32 = 1;

// ─────────────────────────────────────────────────────────────────────────────
// 离线确定性反思引擎
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Default)]
struct Hit {
    count: u32,
    total_ms: u64,
}

impl Hit {
    fn observe(&mut self, elapsed_ms: u64) {
        self.count = self.count.saturating_add(1);
        self.total_ms = self.total_ms.saturating_add(elapsed_ms);
    }

    fn avg_ms(&self) -> u64 {
        if self.count == 0 {
            0
        } else {
            self.total_ms / u64::from(self.count)
        }
    }
}

/// 延迟动手：首次写盘太晚，或「别只调研」提醒反复出现。
fn is_late_first_edit(record: &TurnTelemetry) -> bool {
    record
        .first_edit_turn
        .is_some_and(|turn| turn >= LATE_FIRST_EDIT_TURN)
        || record.no_edit_nudges >= LATE_NO_EDIT_NUDGES
}

/// 碎步编辑：单点 `Edit` 太多且几乎不用 `ApplyPatch` 合批。
fn is_fragmented_edit(record: &TurnTelemetry) -> bool {
    record.edit_count >= FRAGMENTED_EDIT_COUNT
        && record.edit_count
            > record.apply_patch_count.saturating_mul(FRAGMENTED_EDIT_RATIO)
}

/// 工具高频报错。
fn is_tool_error_heavy(record: &TurnTelemetry) -> bool {
    record.tool_error_count >= TOOL_ERROR_THRESHOLD
}

/// 离线反思：扫描遥测记录，按 `workspace_hash` 识别 3 类高频行为退化，
/// 生成 / 更新对应的 `Shadow` 候选策略。
///
/// 纯函数、确定性、零模型费用。语义：
/// - 新退化 → 追加一条 `Shadow` 候选（`baseline_avg_ms = observed_avg_ms = 命中回合平均耗时`）；
/// - 已存在 → 只把 `evidence_count` 抬到观测值（**绝不改已有 `state` / 试炼计数**，
///   否则反复反思会把 `Active` 打回 `Shadow`、或让 `RolledBack` 自动复活）；
/// - 已有策略在本批记录里无命中 → 原样保留（不删除）。
pub fn reflect_from_telemetry(
    records: &[TurnTelemetry],
    existing: &[LearnedPolicy],
    now_ms: u64,
) -> Vec<LearnedPolicy> {
    let mut buckets: BTreeMap<String, [Hit; 3]> = BTreeMap::new();
    for record in records {
        let hash = record.workspace_hash.trim();
        if hash.is_empty() {
            continue;
        }
        let slot = buckets
            .entry(hash.to_string())
            .or_insert_with(|| [Hit::default(); 3]);
        if is_late_first_edit(record) {
            slot[0].observe(record.elapsed_ms);
        }
        if is_fragmented_edit(record) {
            slot[1].observe(record.elapsed_ms);
        }
        if is_tool_error_heavy(record) {
            slot[2].observe(record.elapsed_ms);
        }
    }

    let mut out: Vec<LearnedPolicy> = existing.to_vec();
    let mut created: Vec<LearnedPolicy> = Vec::new();
    for (hash, hits) in &buckets {
        for (index, hit) in hits.iter().enumerate() {
            if hit.count < MIN_HITS {
                continue;
            }
            let trigger = TRIGGERS[index];
            let id = format!("{hash}-{trigger}");
            if let Some(policy) = out.iter_mut().find(|policy| policy.id == id) {
                if hit.count > policy.evidence_count {
                    policy.evidence_count = hit.count;
                    policy.updated_at_ms = now_ms;
                }
                continue;
            }
            let baseline = hit.avg_ms();
            created.push(LearnedPolicy {
                id,
                scope: PolicyScope::Workspace(hash.clone()),
                trigger: trigger.to_string(),
                rule: RULES[index].to_string(),
                state: PolicyState::Shadow,
                evidence_count: hit.count,
                positive_trials: 0,
                negative_trials: 0,
                baseline_avg_ms: baseline,
                observed_avg_ms: baseline,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
            });
        }
    }
    out.extend(created);
    out
}

// ─────────────────────────────────────────────────────────────────────────────
// 灰度晋升 / 自动回滚状态机
// ─────────────────────────────────────────────────────────────────────────────

/// 记一次试炼结果，并按状态机推进：`Shadow` 正向达标晋升 `Active`，
/// `Active` 指标恶化自动回滚 `RolledBack`。
///
/// `observed_ms` 会累进 `observed_avg_ms`（滑窗平均，按试炼次数加权）；
/// `baseline_avg_ms` 只在提炼时定下，不被试炼改写。
pub fn evaluate_policy_trial(
    policy: &mut LearnedPolicy,
    improved: bool,
    observed_ms: u64,
    now_ms: u64,
) {
    let trials_before = policy.trials();
    policy.observed_avg_ms = if trials_before == 0 {
        observed_ms
    } else {
        let sum = u128::from(policy.observed_avg_ms) * u128::from(trials_before)
            + u128::from(observed_ms);
        (sum / u128::from(trials_before + 1)) as u64
    };
    if improved {
        policy.positive_trials = policy.positive_trials.saturating_add(1);
    } else {
        policy.negative_trials = policy.negative_trials.saturating_add(1);
    }
    policy.updated_at_ms = now_ms;

    match policy.state {
        PolicyState::Shadow => {
            if policy.positive_trials >= PROMOTE_POSITIVE_TRIALS && policy.negative_trials == 0 {
                policy.state = PolicyState::Active;
            }
        }
        PolicyState::Active => {
            let degraded = policy.negative_trials >= ROLLBACK_NEGATIVE_TRIALS
                && (policy.observed_avg_ms as f64)
                    > (policy.baseline_avg_ms as f64) * ROLLBACK_LATENCY_FACTOR;
            if degraded {
                policy.state = PolicyState::RolledBack;
            }
        }
        // 已回滚的策略不自动复活：只有人类主权（[`approve_policy`]）能再启用。
        PolicyState::RolledBack => {}
    }
}

/// 人类主权：批准一条策略 → `Active`（同时清零负向计数，避免刚启用就被自动回滚）。
pub fn approve_policy(policies: &mut [LearnedPolicy], id: &str, now_ms: u64) -> bool {
    match policies.iter_mut().find(|policy| policy.id == id) {
        Some(policy) => {
            policy.state = PolicyState::Active;
            policy.negative_trials = 0;
            policy.updated_at_ms = now_ms;
            true
        }
        None => false,
    }
}

/// 人类主权：回滚一条策略 → `RolledBack`。
pub fn rollback_policy(policies: &mut [LearnedPolicy], id: &str, now_ms: u64) -> bool {
    match policies.iter_mut().find(|policy| policy.id == id) {
        Some(policy) => {
            policy.state = PolicyState::RolledBack;
            policy.updated_at_ms = now_ms;
            true
        }
        None => false,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 保 Prompt Cache 的冻结前缀导出
// ─────────────────────────────────────────────────────────────────────────────

/// 导出可**一次性冻结进会话前缀**的规则文本（会话初始化时调用一次，之后不再变）。
///
/// 只收：`state == Active` 且（`Global` 或 `Workspace(workspace_hash)`）的策略；
/// 按 `evidence_count` 降序 → `updated_at_ms` 降序 → id 升序排序，去重后截断到
/// `max_rules`（`0` = 用默认上限 [`MAX_FROZEN_PREFIX_RULES`]，且永不超过它）。
///
/// 作用域隔离是硬要求：别的 `workspace_hash` 的 `Active` 策略绝不会出现在这里。
pub fn frozen_prefix_rules(
    policies: &[LearnedPolicy],
    workspace_hash: &str,
    max_rules: usize,
) -> Vec<String> {
    let cap = if max_rules == 0 {
        MAX_FROZEN_PREFIX_RULES
    } else {
        max_rules.min(MAX_FROZEN_PREFIX_RULES)
    };
    let mut eligible: Vec<&LearnedPolicy> = policies
        .iter()
        .filter(|policy| policy.state == PolicyState::Active)
        .filter(|policy| policy.scope.applies_to(workspace_hash))
        .collect();
    eligible.sort_by(|a, b| a.prefix_rank().cmp(&b.prefix_rank()));

    let mut rules: Vec<String> = Vec::new();
    for policy in eligible {
        let rule = policy.rule.trim();
        if rule.is_empty() || rules.iter().any(|seen| seen == rule) {
            continue;
        }
        rules.push(rule.to_string());
        if rules.len() >= cap {
            break;
        }
    }
    rules
}

// ─────────────────────────────────────────────────────────────────────────────
// Phase 8 · Wave P8-2：生产主循环闭环（冻结前缀注入 + 回合结束自动评判）
// ─────────────────────────────────────────────────────────────────────────────

/// 冻结前缀块的固定表头（确定性，无 emoji）。
pub const FROZEN_POLICY_HEADER: &str = "[本会话冻结策略]";

/// 把 [`frozen_prefix_rules`] 的结果压成一个**极简紧凑、确定性**的前缀块，
/// 供 Agent 在**会话初始化时一次性**追加到静态系统提示词尾部。
///
/// 无生效策略 ⇒ 返回 `None`：调用方**一个字节都不追加**（0 额外 Token，前缀逐字节不变）。
/// 非空时以 `\n\n` 开头（自带分隔符，调用方直接 `push_str` 即可），单会话内永不变化。
pub fn format_frozen_policy_block(
    policies: &[LearnedPolicy],
    workspace_hash: &str,
    max_rules: usize,
) -> Option<String> {
    let rules = frozen_prefix_rules(policies, workspace_hash, max_rules);
    if rules.is_empty() {
        return None;
    }
    let mut block = String::with_capacity(64 + rules.len() * 48);
    block.push_str("\n\n");
    block.push_str(FROZEN_POLICY_HEADER);
    for rule in &rules {
        block.push_str("\n- ");
        block.push_str(rule);
    }
    Some(block)
}

/// 按 `trigger` 判定本轮是否**改善**（`None` = 未知 trigger，跳过试炼）。
fn turn_improved(trigger: &str, record: &TurnTelemetry) -> Option<bool> {
    if trigger == TRIGGER_LATE_FIRST_EDIT {
        let early = record
            .first_edit_turn
            .map(|turn| turn < LATE_FIRST_EDIT_TURN)
            .unwrap_or(true);
        return Some(early && record.no_edit_nudges < LATE_NO_EDIT_NUDGES);
    }
    if trigger == TRIGGER_FRAGMENTED_EDIT {
        let batched = record.apply_patch_count.saturating_mul(FRAGMENTED_EDIT_RATIO)
            >= record.edit_count;
        return Some(record.edit_count < FRAGMENTED_EDIT_COUNT || batched);
    }
    if trigger == TRIGGER_TOOL_ERRORS || trigger == "high_tool_error" {
        return Some(record.tool_error_count < TOOL_ERROR_THRESHOLD);
    }
    None
}

/// 回合结束的自动闭环评判：读 `<data_root>/config/ai/learned-policies.json`，
/// 对**作用域匹配本回合 `workspace_hash` 或 `Global`** 且处于 `Shadow` / `Active` 的
/// 策略，按本轮遥测记一次试炼（[`evaluate_policy_trial`]），有变更则原子写回。
///
/// 返回本次更新的策略条数。任何 IO / 解析错误静默降级为 `0` —— **绝不阻断 Agent**。
pub fn apply_turn_feedback(data_root: &Path, record: &TurnTelemetry, now_ms: u64) -> usize {
    let mut policies = load_policies(data_root);
    if policies.is_empty() {
        return 0;
    }
    let hash = record.workspace_hash.trim();
    let mut updated = 0usize;
    for policy in policies.iter_mut() {
        if !matches!(policy.state, PolicyState::Shadow | PolicyState::Active) {
            continue;
        }
        if !policy.scope.applies_to(hash) {
            continue;
        }
        let Some(improved) = turn_improved(policy.trigger.as_str(), record) else {
            continue;
        };
        evaluate_policy_trial(policy, improved, record.elapsed_ms, now_ms);
        updated += 1;
    }
    if updated == 0 {
        return 0;
    }
    if save_policies(data_root, &policies).is_err() {
        return 0;
    }
    updated
}

// ─────────────────────────────────────────────────────────────────────────────
// 原子持久化
// ─────────────────────────────────────────────────────────────────────────────

/// `<data_root>/config/ai/learned-policies.json`。
pub fn policies_path(data_root: &Path) -> PathBuf {
    data_root.join(POLICIES_REL_PATH)
}

/// 读已持久化的策略列表。文件不存在 / 坏 JSON 一律返回空表（绝不 panic、不阻断反思）。
pub fn load_policies(data_root: &Path) -> Vec<LearnedPolicy> {
    let path = policies_path(data_root);
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    if let Ok(file) = serde_json::from_str::<PoliciesFile>(&raw) {
        return file.policies;
    }
    // 兼容裸数组形态（手写 / 早期版本）。
    serde_json::from_str::<Vec<LearnedPolicy>>(&raw).unwrap_or_default()
}

/// 原子写入策略列表（同目录临时文件 + `rename`）。
///
/// 半截写入不会污染账本：要么是旧的完整文件，要么是新的完整文件。
pub fn save_policies(data_root: &Path, policies: &[LearnedPolicy]) -> io::Result<PathBuf> {
    let path = policies_path(data_root);
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "policies path has no parent")
    })?;
    fs::create_dir_all(parent)?;
    let envelope = PoliciesFile {
        version: POLICIES_FILE_VERSION,
        policies: policies.to_vec(),
    };
    let body = serde_json::to_string_pretty(&envelope)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    let temp = parent.join(format!(
        "learned-policies.json.tmp-{}",
        std::process::id()
    ));
    fs::write(&temp, body.as_bytes())?;
    // Windows 上 `fs::rename` 走 `MoveFileEx(REPLACE_EXISTING)`，可直接覆盖旧文件。
    if let Err(error) = fs::rename(&temp, &path) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(path)
}

/// 读 `<data_root>/cache/agent-telemetry.jsonl` 的全部记录（坏行跳过，缺文件返回空）。
pub fn load_telemetry_records(data_root: &Path) -> Vec<TurnTelemetry> {
    let raw = match fs::read_to_string(telemetry_path(data_root)) {
        Ok(raw) => raw,
        Err(_) => return Vec::new(),
    };
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<TurnTelemetry>(line).ok())
        .collect()
}

// ─────────────────────────────────────────────────────────────────────────────
// 单元测试
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-self-learning-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    fn record(hash: &str) -> TurnTelemetry {
        TurnTelemetry {
            workspace_hash: hash.to_string(),
            elapsed_ms: 1_000,
            ..TurnTelemetry::default()
        }
    }

    fn policy(id: &str, scope: PolicyScope, state: PolicyState, evidence: u32) -> LearnedPolicy {
        LearnedPolicy {
            id: id.to_string(),
            scope,
            trigger: TRIGGER_LATE_FIRST_EDIT.to_string(),
            rule: format!("规则 {id}"),
            state,
            evidence_count: evidence,
            positive_trials: 0,
            negative_trials: 0,
            baseline_avg_ms: 1_000,
            observed_avg_ms: 1_000,
            created_at_ms: 1,
            updated_at_ms: 1,
        }
    }

    #[test]
    fn reflect_extracts_all_three_degradations_per_workspace() {
        let hash = "aaaaaaaaaaaa";
        let mut records = Vec::new();
        for _ in 0..3 {
            let mut late = record(hash);
            late.first_edit_turn = Some(30);
            late.elapsed_ms = 2_000;
            records.push(late);

            let mut fragmented = record(hash);
            fragmented.edit_count = 14;
            fragmented.apply_patch_count = 1;
            records.push(fragmented);

            let mut errors = record(hash);
            errors.tool_error_count = 5;
            records.push(errors);
        }
        let policies = reflect_from_telemetry(&records, &[], 7_000);
        assert_eq!(policies.len(), 3, "3 类退化各出一条候选");
        for p in &policies {
            assert_eq!(p.state, PolicyState::Shadow, "新候选必须先落在观测态");
            assert_eq!(p.evidence_count, 3);
            assert_eq!(p.created_at_ms, 7_000);
            assert_eq!(p.updated_at_ms, 7_000);
            assert_eq!(p.scope, PolicyScope::Workspace(hash.to_string()));
        }
        let late = policies
            .iter()
            .find(|p| p.trigger == TRIGGER_LATE_FIRST_EDIT)
            .expect("延迟动手");
        assert_eq!(late.rule, RULE_LATE_FIRST_EDIT);
        assert_eq!(late.id, format!("{hash}-{TRIGGER_LATE_FIRST_EDIT}"));
        assert_eq!(late.baseline_avg_ms, 2_000, "基线 = 命中回合平均耗时");
        let fragmented = policies
            .iter()
            .find(|p| p.trigger == TRIGGER_FRAGMENTED_EDIT)
            .expect("碎步编辑");
        assert_eq!(fragmented.rule, RULE_FRAGMENTED_EDIT);
        let errors = policies
            .iter()
            .find(|p| p.trigger == TRIGGER_TOOL_ERRORS)
            .expect("工具报错");
        assert_eq!(errors.rule, RULE_TOOL_ERRORS);

        // `edit_count == 12` 且 `apply_patch_count == 4`（12 > 4*3 不成立）不算碎步。
        let mut balanced = record(hash);
        balanced.edit_count = 12;
        balanced.apply_patch_count = 4;
        assert!(!is_fragmented_edit(&balanced));
        // 单次偶发不成策：只命中 1 条时不出候选。
        let single = reflect_from_telemetry(&records[..1], &[], 1);
        assert!(single.is_empty(), "未达高频门槛不得生成策略");
    }

    #[test]
    fn reflect_keeps_workspace_scopes_isolated() {
        let mut records = Vec::new();
        for _ in 0..2 {
            let mut a = record("aaaaaaaaaaaa");
            a.no_edit_nudges = 3;
            records.push(a);
            let mut b = record("bbbbbbbbbbbb");
            b.tool_error_count = 9;
            records.push(b);
        }
        let policies = reflect_from_telemetry(&records, &[], 10);
        assert_eq!(policies.len(), 2);
        let a: Vec<&LearnedPolicy> = policies
            .iter()
            .filter(|p| p.scope == PolicyScope::Workspace("aaaaaaaaaaaa".to_string()))
            .collect();
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].trigger, TRIGGER_LATE_FIRST_EDIT);
        let b: Vec<&LearnedPolicy> = policies
            .iter()
            .filter(|p| p.scope == PolicyScope::Workspace("bbbbbbbbbbbb".to_string()))
            .collect();
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].trigger, TRIGGER_TOOL_ERRORS);
        // 空 hash 不参与提炼（无从隔离）。
        let blank = reflect_from_telemetry(
            &[record(""), record("")],
            &[],
            10,
        );
        assert!(blank.is_empty());
    }

    #[test]
    fn three_positive_trials_promote_shadow_to_active() {
        let mut p = policy("ws-late", PolicyScope::Workspace("ws".into()), PolicyState::Shadow, 3);
        evaluate_policy_trial(&mut p, true, 900, 2);
        assert_eq!(p.state, PolicyState::Shadow, "1 次正向还不够");
        evaluate_policy_trial(&mut p, true, 800, 3);
        assert_eq!(p.state, PolicyState::Shadow, "2 次正向还不够");
        evaluate_policy_trial(&mut p, true, 700, 4);
        assert_eq!(p.state, PolicyState::Active, "3 次正向、0 负向 ⇒ 晋升");
        assert_eq!(p.positive_trials, 3);
        assert_eq!(p.negative_trials, 0);
        assert_eq!(p.updated_at_ms, 4);
        assert_eq!(p.observed_avg_ms, 800, "滑窗平均 (900+800+700)/3");

        // 只要掺过一次负向，就不满足「negative_trials == 0」，不得晋升。
        let mut dirty = policy("ws-2", PolicyScope::Workspace("ws".into()), PolicyState::Shadow, 3);
        evaluate_policy_trial(&mut dirty, false, 900, 2);
        evaluate_policy_trial(&mut dirty, true, 900, 3);
        evaluate_policy_trial(&mut dirty, true, 900, 4);
        evaluate_policy_trial(&mut dirty, true, 900, 5);
        assert_eq!(dirty.state, PolicyState::Shadow);
        assert_eq!(dirty.negative_trials, 1);
    }

    #[test]
    fn active_policy_auto_rolls_back_when_metrics_degrade() {
        let mut p = policy("ws-late", PolicyScope::Workspace("ws".into()), PolicyState::Active, 5);
        p.baseline_avg_ms = 1_000;
        p.observed_avg_ms = 1_000;
        // 1 次负向 + 耗时恶化：还没到 2 次负向门槛，不回滚。
        evaluate_policy_trial(&mut p, false, 5_000, 2);
        assert_eq!(p.state, PolicyState::Active);
        // 第 2 次负向：observed 平均仍 > 1250 ⇒ 自动回滚。
        evaluate_policy_trial(&mut p, false, 5_000, 3);
        assert_eq!(p.state, PolicyState::RolledBack, "指标恶化必须自愈回滚");
        assert_eq!(p.negative_trials, 2);

        // 负向够 2 次但耗时没恶化（1000 → 1100 ≤ 1250）：保持 Active。
        let mut ok = policy("ws-ok", PolicyScope::Workspace("ws".into()), PolicyState::Active, 5);
        ok.baseline_avg_ms = 1_000;
        ok.observed_avg_ms = 1_000;
        evaluate_policy_trial(&mut ok, false, 1_100, 2);
        evaluate_policy_trial(&mut ok, false, 1_100, 3);
        assert_eq!(ok.state, PolicyState::Active, "耗时未显著恶化不得乱回滚");

        // 已回滚的不会被正向试炼自动复活。
        evaluate_policy_trial(&mut p, true, 100, 4);
        assert_eq!(p.state, PolicyState::RolledBack);
    }

    #[test]
    fn human_approval_and_rollback_override_any_state() {
        let mut policies = vec![
            policy("a", PolicyScope::Global, PolicyState::Shadow, 2),
            policy("b", PolicyScope::Global, PolicyState::Active, 2),
        ];
        assert!(approve_policy(&mut policies, "a", 9));
        assert_eq!(policies[0].state, PolicyState::Active);
        assert_eq!(policies[0].updated_at_ms, 9);
        assert!(rollback_policy(&mut policies, "b", 11));
        assert_eq!(policies[1].state, PolicyState::RolledBack);
        assert_eq!(policies[1].updated_at_ms, 11);
        // 人工重新启用已回滚的策略：清零负向计数，避免立刻又被自动回滚。
        policies[1].negative_trials = 2;
        assert!(approve_policy(&mut policies, "b", 12));
        assert_eq!(policies[1].state, PolicyState::Active);
        assert_eq!(policies[1].negative_trials, 0);
        // 不存在的 id：返回 false，不 panic。
        assert!(!approve_policy(&mut policies, "nope", 1));
        assert!(!rollback_policy(&mut policies, "nope", 1));
    }

    #[test]
    fn frozen_prefix_only_exports_active_rules_of_this_workspace_top_k() {
        let mut policies = vec![
            policy("ws-low", PolicyScope::Workspace("ws".into()), PolicyState::Active, 2),
            policy("ws-high", PolicyScope::Workspace("ws".into()), PolicyState::Active, 9),
            policy("ws-mid", PolicyScope::Workspace("ws".into()), PolicyState::Active, 5),
            policy("ws-shadow", PolicyScope::Workspace("ws".into()), PolicyState::Shadow, 99),
            policy("ws-back", PolicyScope::Workspace("ws".into()), PolicyState::RolledBack, 99),
            policy("other", PolicyScope::Workspace("other".into()), PolicyState::Active, 50),
            policy("global", PolicyScope::Global, PolicyState::Active, 7),
        ];
        // 重复规则文本只出一份。
        policies[0].rule = "规则 ws-mid".to_string();

        let all = frozen_prefix_rules(&policies, "ws", 8);
        assert_eq!(
            all,
            vec![
                "规则 ws-high".to_string(),
                "规则 global".to_string(),
                "规则 ws-mid".to_string(),
            ],
            "按证据数降序，且只含本工作区 + Global 的 Active 策略"
        );
        assert!(!all.iter().any(|rule| rule.contains("other")), "绝不跨项目污染");

        let top1 = frozen_prefix_rules(&policies, "ws", 1);
        assert_eq!(top1, vec!["规则 ws-high".to_string()]);
        // `max_rules = 0` ⇒ 默认上限；超上限请求被截到 MAX_FROZEN_PREFIX_RULES。
        let many: Vec<LearnedPolicy> = (0..20u32)
            .map(|i| {
                let mut p = policy(
                    &format!("g{i:02}"),
                    PolicyScope::Global,
                    PolicyState::Active,
                    100 - i,
                );
                p.rule = format!("全局规则 {i:02}");
                p
            })
            .collect();
        assert_eq!(frozen_prefix_rules(&many, "ws", 0).len(), MAX_FROZEN_PREFIX_RULES);
        assert_eq!(frozen_prefix_rules(&many, "ws", 100).len(), MAX_FROZEN_PREFIX_RULES);
        // 别的 workspace_hash 只看到 Global 的。
        let other = frozen_prefix_rules(&policies, "zzz", 8);
        assert_eq!(other, vec!["规则 global".to_string()]);
        // 空工作区指纹 ⇒ 只能拿到 Global 的（绝不放宽成「全部」）。
        assert_eq!(
            frozen_prefix_rules(&policies, "", 8),
            vec!["规则 global".to_string()]
        );
        // 同一份输入 ⇒ 同一份输出（确定性，供前缀冻结复用）。
        assert_eq!(
            frozen_prefix_rules(&policies, "ws", 8),
            frozen_prefix_rules(&policies, "ws", 8)
        );
    }

    #[test]
    fn reflect_is_idempotent_and_preserves_states() {
        let mut records = Vec::new();
        for _ in 0..2 {
            let mut late = record("ws1ws1ws1ws1");
            late.first_edit_turn = Some(40);
            records.push(late);
        }
        let first = reflect_from_telemetry(&records, &[], 100);
        assert_eq!(first.len(), 1);

        // 人类把它审成 Active 之后再反思：状态不得被打回 Shadow。
        let mut promoted = first.clone();
        approve_policy(&mut promoted, &first[0].id, 150);
        let again = reflect_from_telemetry(&records, &promoted, 200);
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].state, PolicyState::Active);
        assert_eq!(again[0].evidence_count, 2, "证据数没有被重置");
        assert_eq!(again[0].updated_at_ms, 150, "证据未增加时不动时间戳");

        // 证据变多 ⇒ 只抬证据数与时间戳。
        let mut more = records.clone();
        let mut extra = record("ws1ws1ws1ws1");
        extra.no_edit_nudges = 4;
        more.push(extra);
        let grown = reflect_from_telemetry(&more, &promoted, 300);
        assert_eq!(grown.len(), 1, "同一 id 不重复生成");
        assert_eq!(grown[0].evidence_count, 3);
        assert_eq!(grown[0].updated_at_ms, 300);

        // 已回滚的策略不会被反思复活。
        let mut rolled = first.clone();
        rollback_policy(&mut rolled, &first[0].id, 400);
        let after = reflect_from_telemetry(&records, &rolled, 500);
        assert_eq!(after[0].state, PolicyState::RolledBack);
    }

    #[test]
    fn frozen_prefix_block_is_none_without_active_policy() {
        assert!(format_frozen_policy_block(&[], "ws", 8).is_none());
        let shadow = vec![policy(
            "ws-shadow",
            PolicyScope::Workspace("ws".into()),
            PolicyState::Shadow,
            9,
        )];
        assert!(
            format_frozen_policy_block(&shadow, "ws", 8).is_none(),
            "Shadow 只落账本，绝不进前缀"
        );
        let rolled = vec![policy(
            "ws-back",
            PolicyScope::Workspace("ws".into()),
            PolicyState::RolledBack,
            9,
        )];
        assert!(format_frozen_policy_block(&rolled, "ws", 8).is_none());
        let other = vec![policy(
            "other",
            PolicyScope::Workspace("other".into()),
            PolicyState::Active,
            9,
        )];
        assert!(
            format_frozen_policy_block(&other, "ws", 8).is_none(),
            "别的工作区的 Active 不得越界"
        );
    }

    #[test]
    fn frozen_prefix_block_is_compact_deterministic_and_isolated() {
        let mut policies = vec![
            policy("ws-a", PolicyScope::Workspace("ws".into()), PolicyState::Active, 6),
            policy("ws-b", PolicyScope::Workspace("ws".into()), PolicyState::Active, 3),
            policy("g", PolicyScope::Global, PolicyState::Active, 9),
            policy("o", PolicyScope::Workspace("other".into()), PolicyState::Active, 99),
        ];
        policies[3].rule = "别的项目规则".to_string();

        let block = format_frozen_policy_block(&policies, "ws", 8).expect("有 Active 策略");
        assert!(block.starts_with("\n\n"), "自带分隔符，直接 append 到静态前缀");
        assert!(block.contains(FROZEN_POLICY_HEADER));
        assert!(block.contains("规则 g"), "Global 生效");
        assert!(block.contains("规则 ws-a") && block.contains("规则 ws-b"));
        assert!(!block.contains("别的项目规则"), "作用域严格隔离");
        assert_eq!(
            block.lines().filter(|line| line.starts_with("- ")).count(),
            3,
            "只有 3 条规则行，无冗余噪音"
        );
        // 同一份输入 ⇒ 逐字节同一份输出（会话内冻结的前提）。
        assert_eq!(
            block,
            format_frozen_policy_block(&policies, "ws", 8).expect("确定性")
        );
        // Global 保持证据数降序在前。
        assert!(block.find("规则 g").unwrap() < block.find("规则 ws-a").unwrap());
    }

    #[test]
    fn apply_turn_feedback_promotes_shadow_after_three_improved_turns() {
        let root = temp_root("promote");
        let mut candidate = policy(
            "ws-late",
            PolicyScope::Workspace("ws".into()),
            PolicyState::Shadow,
            2,
        );
        candidate.trigger = TRIGGER_LATE_FIRST_EDIT.to_string();
        save_policies(&root, &[candidate]).expect("落盘");

        let mut ok = record("ws");
        ok.first_edit_turn = Some(3);
        ok.no_edit_nudges = 0;
        for round in 0..3u64 {
            assert_eq!(apply_turn_feedback(&root, &ok, 10 + round), 1);
        }
        let stored = load_policies(&root);
        assert_eq!(stored[0].state, PolicyState::Active, "连续 3 轮改善 ⇒ 晋升 Active");
        assert_eq!(stored[0].positive_trials, 3);
        assert_eq!(stored[0].negative_trials, 0);
        assert_eq!(stored[0].updated_at_ms, 12);
    }

    #[test]
    fn apply_turn_feedback_rolls_back_active_on_latency_degradation() {
        let root = temp_root("rollback");
        let mut active = policy(
            "ws-late",
            PolicyScope::Workspace("ws".into()),
            PolicyState::Active,
            4,
        );
        active.trigger = TRIGGER_LATE_FIRST_EDIT.to_string();
        active.baseline_avg_ms = 1_000;
        active.observed_avg_ms = 1_000;
        save_policies(&root, &[active]).expect("落盘");

        let mut bad = record("ws");
        bad.first_edit_turn = Some(40);
        bad.elapsed_ms = 6_000;
        assert_eq!(apply_turn_feedback(&root, &bad, 20), 1);
        assert_eq!(load_policies(&root)[0].state, PolicyState::Active, "1 次负向还不够");
        assert_eq!(apply_turn_feedback(&root, &bad, 21), 1);

        let stored = load_policies(&root);
        assert_eq!(stored[0].state, PolicyState::RolledBack, "耗时显著恶化必须自愈回滚");
        assert_eq!(stored[0].negative_trials, 2);
        // 回滚后不再参与试炼（永不自动复活）。
        assert_eq!(apply_turn_feedback(&root, &bad, 22), 0);
        assert_eq!(load_policies(&root)[0].state, PolicyState::RolledBack);
    }

    #[test]
    fn apply_turn_feedback_degrades_silently_on_missing_or_idle_state() {
        let missing = temp_root("missing");
        // 目录存在但账本缺失 ⇒ 0，不报错、不建文件。
        assert_eq!(apply_turn_feedback(&missing, &record("ws"), 1), 0);
        assert!(!policies_path(&missing).exists());
        // 根目录根本不存在 ⇒ 同样静默 0。
        assert_eq!(
            apply_turn_feedback(&missing.join("nope").join("deep"), &record("ws"), 1),
            0
        );
        // 只有别的工作区的策略 ⇒ 本轮不记试炼。
        let root = temp_root("idle");
        save_policies(
            &root,
            &[policy(
                "other",
                PolicyScope::Workspace("other".into()),
                PolicyState::Shadow,
                3,
            )],
        )
        .expect("落盘");
        assert_eq!(apply_turn_feedback(&root, &record("ws"), 1), 0);
        assert_eq!(load_policies(&root)[0].positive_trials, 0);
        // 空 workspace_hash ⇒ 只有 Global 策略可被评判。
        let global_only = temp_root("global");
        let mut g = policy("g", PolicyScope::Global, PolicyState::Shadow, 2);
        g.trigger = TRIGGER_TOOL_ERRORS.to_string();
        save_policies(&global_only, &[g]).expect("落盘");
        assert_eq!(apply_turn_feedback(&global_only, &record(""), 5), 1);
        assert_eq!(load_policies(&global_only)[0].positive_trials, 1);
    }

    #[test]
    fn policies_persist_atomically_under_config_ai() {
        let root = temp_root("persist");
        assert!(load_policies(&root).is_empty(), "缺文件 ⇒ 空表，不报错");

        let policies = vec![
            policy("ws-late", PolicyScope::Workspace("ws".into()), PolicyState::Active, 4),
            policy("g-err", PolicyScope::Global, PolicyState::Shadow, 2),
        ];
        let path = save_policies(&root, &policies).expect("落盘成功");
        assert_eq!(path, root.join("config").join("ai").join("learned-policies.json"));
        assert!(path.exists());
        // 落盘形态：带版本号的信封，`scope` / `state` 是稳定机器可读键。
        let raw = fs::read_to_string(&path).expect("读回原文");
        let doc: serde_json::Value = serde_json::from_str(&raw).expect("合法 JSON");
        assert_eq!(doc["version"], serde_json::json!(POLICIES_FILE_VERSION));
        assert_eq!(doc["policies"][0]["scope"], serde_json::json!({"workspace": "ws"}));
        assert_eq!(doc["policies"][1]["state"], serde_json::json!("shadow"));

        let loaded = load_policies(&root);
        assert_eq!(loaded, policies, "落盘 → 读回必须逐字段相等");

        // 覆盖写：第二次写入替换旧内容，且不留下临时文件。
        let smaller = vec![policy("g-err", PolicyScope::Global, PolicyState::RolledBack, 2)];
        save_policies(&root, &smaller).expect("覆盖写成功");
        assert_eq!(load_policies(&root), smaller);
        let leftovers: Vec<String> = fs::read_dir(root.join("config").join("ai"))
            .expect("读目录")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "不得留下临时文件：{leftovers:?}");

        // 坏 JSON ⇒ 空表，绝不 panic / 阻断反思。
        fs::write(&path, b"{ not json").expect("写坏文件");
        assert!(load_policies(&root).is_empty());
        // 裸数组形态也读得回来。
        let raw = serde_json::to_string(&smaller).expect("序列化");
        fs::write(&path, raw).expect("写数组");
        assert_eq!(load_policies(&root), smaller);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn telemetry_records_round_trip_into_reflection() {
        let root = temp_root("telemetry");
        let hash = "feedfacecafe";
        for i in 0..2u32 {
            let rec = TurnTelemetry {
                session_id: format!("s{i}"),
                workspace_hash: hash.to_string(),
                first_edit_turn: Some(26),
                elapsed_ms: 1_500,
                ..TurnTelemetry::default()
            };
            crate::telemetry::append_telemetry(&root, &rec).expect("追加遥测");
        }
        let records = load_telemetry_records(&root);
        assert_eq!(records.len(), 2);
        let policies = reflect_from_telemetry(&records, &load_policies(&root), 42);
        assert_eq!(policies.len(), 1);
        assert_eq!(policies[0].trigger, TRIGGER_LATE_FIRST_EDIT);
        save_policies(&root, &policies).expect("落盘");
        let reloaded = load_policies(&root);
        // 再跑一次反思：幂等，不重复生成。
        let again = reflect_from_telemetry(&records, &reloaded, 43);
        assert_eq!(again.len(), 1);
        // 缺 telemetry 文件 ⇒ 空记录。
        assert!(load_telemetry_records(&temp_root("telemetry-missing")).is_empty());
        let _ = fs::remove_dir_all(&root);
    }
}
