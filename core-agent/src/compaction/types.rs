// core-agent/src/compaction/types.rs
//
// 压缩入口模式与结果载体：`Compact` / `CompactOutcome` / `CompactionRestore` / `ElidePlan`。

use super::*;

/// 压缩强度。三档对应三个调用场景，区别只在「允不允许丢整条消息」。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Compact {
    /// 只瘦身：把旧的大块 `tool_result` 换成占位串。挤不出来就原样返回 ——
    /// 宁可等到达丢弃水位，也不在这个水位上改历史结构（那等于白丢一次缓存）。
    /// **走成本模型**（`worthwhile_elisions`）：因为此时缓存多半是热的，动一下要付代价。
    Elide,
    /// **冷缓存档**（2026-10-01 新增）：「每轮微清理」走这条。
    ///
    /// 与 `Elide` 的唯一区别：**不**走成本模型、**不**受水位与滞回约束。
    /// 前提由调用方保证 —— 只有「距上次请求已超过缓存 TTL」才允许用它，
    /// 那时端点侧那份缓存本来就过期了，Δ 的代价是 0，判据恒成立，算了也白算。
    ElideCold,
    /// 水位到顶：先瘦身；确实挤不出来（体积在对话本身）才整条丢弃。
    /// 现在软总结（`Summarize`）在 70% 先接管；本档保留给 95% / 兼容与单测。
    #[allow(dead_code)]
    Drop,
    /// **append-only 全量**（2026-10-24，P6 全量形态；**默认关**，见 [`compact_append_only_enabled`]）。
    ///
    /// 0.95 水位上**不删消息**：先把**全部**可重现大块（连尾部一起，只留最近 2 条）换成指针，
    /// 再按 [`append_only_must_drop`] 折算 —— 折算后仍可能撞预算才回落到今天的 `Drop`。
    /// 与 `Force` 的区别：`Force` 是「已经撞了 400，必须压下去」，本档是「尽量不丢」。
    AppendOnly,
    /// 7 成水位：**不先瘦身**，直接把较老的一段原文丢掉并总结成结构化 Brief。
    /// 摘要是主压缩手段：只有原文完整，`Discoveries / Attempts / Commands` 才不会
    /// 被 `[elided]` 占位串替代。保留最近尾部。
    Summarize,
    /// 400 兜底：直接丢弃 —— 已被端点判超限，没时间再试一轮。
    Force,
}

/// 压缩结果：改了前缀的条数（瘦身）与丢掉的条数。
/// 调用方据此决定**是否推进滞回时钟** —— 「扫了一圈但决定不动」不算压缩过。
pub(crate) struct CompactOutcome {
    pub(crate) elided: usize,
    pub(crate) dropped: usize,
    /// 被丢掉的那些消息本身（摘要压缩要用，backlog §8.2）。
    /// 一并带出来而不是在 `compact_history` 里调模型，是为了让这个函数**保持纯的** ——
    /// 它现在被 8 处测试直接调用，卷进网络请求后就没法单测了。
    pub(crate) dropped_msgs: Vec<Value>,
    /// 被**瘦身**（elide）的可重现工具调用（合成 tool_use 消息：工具名 + 入参）。
    ///
    /// 带出来只用于构造结论检索查询串（被瘦区间的标识符 / 原文片段）——
    /// 本函数同样**不写盘、不调模型**，保持纯的。CMD-075 起不再据此生成占位结论。
    pub(crate) elided_msgs: Vec<Value>,
    /// 压缩过程中**插回**历史的合成消息条数（`TRIMMED_MARKER` / 用户要求 / 任务快照）。
    ///
    /// 调用方必须拿它修正回滚锚点 `base`。**这是一个 2026-09-18 一并修掉的既有 off-by-one**：
    /// `base` 是「本轮第一条消息的下标」，而 `finish_error` 用 `history.truncate(base)` 回滚。
    /// 压缩把 `head..cut` 抽走（base 要减 dropped），但插回来的合成消息位于**下标 0**，
    /// 也在 base 之前 ⇒ base 必须**加**回来。
    ///
    /// CMD-028 P1-24：本字段现在最多是 **1**（三条合成文本合并成一条消息），与历史实际
    /// 增长量逐字对齐 —— 原来每插一条就 +1，回滚会多切真实历史。
    pub(crate) pinned: usize,
    /// 被丢弃区间的**起点下标**（= drain 时的 `head`；没有丢弃时为 `None`）。
    ///
    /// CMD-028 P1-24：这是 `base` 漂移的根治。`base` 被定义成「本轮第一条消息的下标」，
    /// 而**删除发生在 base 之前**时（`first_dropped < base`），`base` 只会变小而不该
    /// 变成另一个值；原实现一律 `base.saturating_sub(dropped) + pinned` —— 当丢弃区间
    /// 整段都在 base 之后（本轮自己的消息被 Force 丢掉）时，减法就把锚点拖到了「上一轮
    /// 中间」，`finish_error` 的 `truncate(base)` 于是切掉不该切的东西。
    /// 判据：`base -= min(dropped, base.saturating_sub(first_dropped))`
    ///（只减「确实落在 base 之前的那部分」）。
    pub(crate) first_dropped: Option<usize>,
    /// 这次压缩一共**省下多少正文**（瘦身的原文字数 + 被丢消息的正文），
    /// 带 CJK 字符数，供 [`compaction_estimate`] 做保守 token 折算。
    pub(crate) freed: TextVolume,
}

/// `restore_after_compaction` 的结果（CMD-045）。
///
/// `added` 是老字段的语义（插回历史的合成消息条数，调用方拿它修正回滚锚点 `base`）；
/// 其余三样是这次压缩**真正定下来**的内容，专供 `system/context_compacted` 事件 ——
/// 事件必须在 restore 之后发，就是因为它们在这里才存在。
pub(crate) struct CompactionRestore {
    pub(crate) added: usize,
    /// 插回历史的合成消息**正文体量**（字符 + CJK）：估算压缩后体积时加回去（CMD-064）。
    pub(crate) added_volume: TextVolume,
    /// 钉回历史的那段摘要正文（空 = 这次没有摘要，只有瘦身）。
    pub(crate) summary: String,
    /// 这次写入索引的结论正文（给前端渲染「沉淀结论」）。
    pub(crate) conclusions: Vec<String>,
    /// 回注的指针条数（`[elided pointers]` 里列了几条可重跑调用）。
    pub(crate) pointers_count: usize,
}

/// 瘦身档的成本模型算出来的一个方案（`picked` 为空 = 判定「不值得压」）。
///
/// `sigma` / `delta` / `net` 是**判据本身用的那几个数**，一并带出来只为日志 ——
/// 事后复盘时不必再猜「当时为什么压了 / 为什么没压」。
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct ElidePlan {
    pub(crate) picked: Vec<(usize, usize, usize)>,
    /// 省下的字符数（永久省）
    pub(crate) sigma: usize,
    /// 被作废的后缀字符数（改完要全价重发一次的那部分）
    pub(crate) delta: usize,
    /// `σ × ELIDE_PAYBACK_REQUESTS − Δ × CACHE_HIT_DISCOUNT`（> 0 才值得动手）
    pub(crate) net: i128,
}

/// 瘦身档的**成本模型**（A15，2026-09-21）：从候选里挑出「值得动」的那一段。
///
/// 收益与代价都用**字符数**（两侧同系数，所以不必换算成 token）：
///   σ = 省下的字符 —— 这条消息此后每次请求都少发这些，而且**永久**（会话继续活着）
///   Δ = 被作废的后缀字符 —— `history[k..]` 瘦身之后再剩下的部分：改过之后它与端点侧
///       已落盘的缓存对不上，要**全价（miss）重发一次**，命中价是它的 1/50
/// 判据（两个常数的出处见各自注释）：
///   `σ × ELIDE_PAYBACK_REQUESTS > Δ × CACHE_HIT_DISCOUNT`
/// 白话：**省下的体积要真的多于被作废的体积**，否则就是「省小废大」。
///
/// 为什么只需要枚举一个下标 k：给定「最靠前被瘦身的那个块」k，**把 k 之后的候选全瘦掉
/// 永远不比只瘦一部分差** —— σ 变大、Δ 变小，两头都改善。所以自由度只有一个：k 定在哪。
/// 这里在候选下标上枚举（后缀和 O(1) 取值），取净收益最大的那个。
///
/// 注意这条判据管的是「**要不要**压」；`Drop` / `Force` 两档是防 400 的安全刚需，
/// 照旧**无条件**压，不走这里（见 `compact_history()` 的调用点）。
pub(crate) fn worthwhile_elisions(history: &[Value], candidates: &[(usize, usize, usize)]) -> ElidePlan {
    let empty = ElidePlan { picked: Vec::new(), sigma: 0, delta: 0, net: 0 };
    if candidates.is_empty() {
        return empty;
    }
    let n = history.len();
    // 逐条消息的 JSON 字符数：Δ 要算「k 之后剩下的全部」，不只是候选块本身
    let msg_chars: Vec<usize> = history
        .iter()
        .map(|m| serde_json::to_string(m).unwrap_or_default().chars().count())
        .collect();
    let mut suffix_msg = vec![0usize; n + 1];
    for i in (0..n).rev() {
        suffix_msg[i] = suffix_msg[i + 1].saturating_add(msg_chars[i]);
    }
    // 候选块先按消息聚合，再做后缀和（同一条消息里可能不止一个可瘦的块）
    let mut cand_at = vec![0usize; n + 1];
    for (mi, _, chars) in candidates {
        if *mi < n {
            cand_at[*mi] = cand_at[*mi].saturating_add(*chars);
        }
    }
    let mut suffix_cand = vec![0usize; n + 1];
    for i in (0..n).rev() {
        suffix_cand[i] = suffix_cand[i + 1].saturating_add(cand_at[i]);
    }

    let mut best: Option<(usize, usize, usize, i128)> = None; // (k, σ, Δ, net)
    for &(mi, _, _) in candidates {
        if best.map(|(k, _, _, _)| k) == Some(mi) {
            continue;
        }
        let sigma = suffix_cand[mi];
        let delta = suffix_msg[mi].saturating_sub(sigma);
        let net = sigma as i128 * ELIDE_PAYBACK_REQUESTS as i128
            - delta as i128 * CACHE_HIT_DISCOUNT as i128;
        if best.map(|(_, _, _, b)| net > b).unwrap_or(true) {
            best = Some((mi, sigma, delta, net));
        }
    }
    match best {
        Some((k, sigma, delta, net)) if net > 0 => ElidePlan {
            picked: candidates
                .iter()
                .cloned()
                .filter(|(mi, _, _)| *mi >= k)
                .collect(),
            sigma,
            delta,
            net,
        },
        Some((_, sigma, delta, net)) => ElidePlan { picked: Vec::new(), sigma, delta, net },
        None => empty,
    }
}
