//! 四条硬边界的校验函数：Scope Firewall、边白名单、LTC 衰减权重。

use super::*;

// ── 校验 / 边界规则 ───────────────────────────────────────────────────

pub(super) fn validate_scope(scope: &str) -> Result<(), String> {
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

pub(super) fn validate_node(node: &NodeInput) -> Result<(), String> {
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

pub(super) fn validate_edge_kind(kind: &str) -> Result<(), String> {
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
pub(super) fn edge_scope_ok(src: &str, dst: &str, promoted: bool) -> bool {
    src == dst || src == "global" || dst == "global" || promoted
}

/// Scope Firewall 的窄口径（只用于巩固时的同域强化）。
pub(super) fn shares_scope(a: &str, b: &str) -> bool {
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
