//! Typed Spreading Activation（墨滴扩散）：锚点收集、方向门控与能量传播。

use super::*;

// ── Typed Spreading Activation / 墨滴扩散 ────────────────────────────

/// 查询锚点向量（按模型槽位分开）：方向门控需要「原始查询向量」。
pub(super) struct QueryAnchor {
    pub(super) data: Vec<i8>,
    pub(super) dim: usize,
    pub(super) norm_sq: u32,
}

/// 把查询期各后端的向量按 `VecIndexCache::models` 槽位索引，供扩散门控使用。
pub(super) fn collect_anchors(
    cache: &VecIndexCache,
    query_vectors: &[(String, QuantizedVec)],
) -> HashMap<u8, QueryAnchor> {
    let mut out: HashMap<u8, QueryAnchor> = HashMap::new();
    for (model, vector) in query_vectors {
        let Some(slot) = cache.models.iter().position(|candidate| candidate == model) else {
            continue;
        };
        let norm_sq: i64 = vector
            .data
            .iter()
            .map(|value| i64::from(*value) * i64::from(*value))
            .sum();
        out.entry(slot as u8).or_insert_with(|| QueryAnchor {
            data: vector.data.clone(),
            dim: vector.dim,
            norm_sq: norm_sq.clamp(0, i64::from(u32::MAX)) as u32,
        });
    }
    out
}

/// 扩散跳数：默认 2，可经 `LUNAC_SEMANTIC_DIFFUSION_HOPS` 调到 0~3。
///
/// `0` 是 A/B 对照用的「关闭扩散」档：`hybrid_search` 会直接跳过
/// [`spread_activation`]，纯走 BM25 + 向量 RRF；其余取值夹在 `0..=DIFFUSION_MAX_HOPS`。
pub(super) fn diffusion_hops() -> usize {
    parse_diffusion_hops(std::env::var("LUNAC_SEMANTIC_DIFFUSION_HOPS").ok().as_deref())
}

/// 纯解析 `LUNAC_SEMANTIC_DIFFUSION_HOPS` 的取值（抽出来便于无环境变量竞态的单测）。
pub(super) fn parse_diffusion_hops(raw: Option<&str>) -> usize {
    raw.and_then(|value| value.trim().parse::<usize>().ok())
        .map(|hops| hops.min(DIFFUSION_MAX_HOPS))
        .unwrap_or(DIFFUSION_DEFAULT_HOPS)
}

/// 方向惯性门控：`max(0, cos(vec_v, λ·vec_q + (1-λ)·vec_u))`。
///
/// 量化向量已 L2 归一化，故用 int8 点积算两项余弦再做加权平均即近似原式；
/// 跨模型（不同 embedding 空间）无法比较时退回 1.0，完全交给边类型亲和度门控。
pub(super) fn directional_gate(
    cache: &VecIndexCache,
    from: usize,
    to: usize,
    anchors: &HashMap<u8, QueryAnchor>,
) -> f32 {
    let Some(from_entry) = cache.entries.get(from) else {
        return 0.0;
    };
    let Some(to_entry) = cache.entries.get(to) else {
        return 0.0;
    };
    let anchor = anchors
        .get(&to_entry.model_slot)
        .filter(|anchor| anchor.dim == usize::from(to_entry.dim));
    let cos_query = anchor.map(|anchor| {
        cosine_i8_slice(
            &anchor.data,
            anchor.norm_sq,
            &to_entry.data,
            to_entry.norm_sq,
        )
    });
    let same_space =
        from_entry.model_slot == to_entry.model_slot && from_entry.dim == to_entry.dim;
    let cos_source = if same_space {
        Some(cosine_i8_slice(
            &from_entry.data,
            from_entry.norm_sq,
            &to_entry.data,
            to_entry.norm_sq,
        ))
    } else {
        None
    };
    match (cos_query, cos_source) {
        // 两侧都在同一 embedding 空间：按定义算 `cos(vec_v, λ·vec_q + (1-λ)·vec_u)`。
        // 注意归一化因子 |λq + (1-λ)u| 不能省：省掉会把门控压成“两个余弦的
        // 加权平均”，比定义式严格偏小，真种子边会被误剪。
        (Some(cos_query), Some(cos_source)) => {
            let lambda = DIFFUSION_QUERY_WEIGHT;
            let other = 1.0 - lambda;
            let anchor = anchor.expect("cos_query implies an anchor");
            let cos_pair = if same_space {
                cosine_i8_slice(
                    &anchor.data,
                    anchor.norm_sq,
                    &from_entry.data,
                    from_entry.norm_sq,
                )
            } else {
                0.0
            };
            let blended_norm_sq =
                lambda * lambda + other * other + 2.0 * lambda * other * cos_pair;
            let blended_norm = blended_norm_sq.max(1e-3).sqrt();
            ((lambda * cos_query + other * cos_source) / blended_norm).clamp(0.0, 1.0)
        }
        // 只有一侧可用（跨模型 / 缺锚点）：退回该侧余弦，等价于对应退化式。
        (Some(cos_query), None) => cos_query.clamp(0.0, 1.0),
        (None, Some(cos_source)) => cos_source.clamp(0.0, 1.0),
        (None, None) => 1.0,
    }
}

/// 从 RRF 融合结果取 top-N 作为种子能量，沿类型门控的稀疏图扩散（默认 2 跳）。
///
/// 返回 `(entry 下标, 累计扩散能量)` 与本次扩散耗时（毫秒）。种子本身不计入
/// 返回值（融合阶段单独保留种子分数），只累计真正「被邻居带进来」的能量。
pub(super) fn spread_activation(
    cache: &VecIndexCache,
    fused: &[(i64, f32)],
    anchors: &HashMap<u8, QueryAnchor>,
) -> (Vec<(u32, f32)>, f64) {
    let started = Instant::now();
    let len = cache.entries.len();
    if len == 0 || fused.is_empty() {
        return (Vec::new(), started.elapsed().as_secs_f64() * 1000.0);
    }
    let max_seed = fused
        .iter()
        .take(DIFFUSION_SEED_COUNT)
        .map(|(_, score)| *score)
        .fold(0.0f32, f32::max);
    if !max_seed.is_finite() || max_seed <= 0.0 {
        return (Vec::new(), started.elapsed().as_secs_f64() * 1000.0);
    }
    let mut energy = vec![0.0f32; len];
    let mut active: Vec<u32> = Vec::with_capacity(DIFFUSION_SEED_COUNT);
    for (chunk_id, score) in fused.iter().take(DIFFUSION_SEED_COUNT) {
        let Some(&index) = cache.chunk_index.get(chunk_id) else {
            continue;
        };
        let seed = (*score / max_seed).clamp(0.0, 1.0);
        if seed < DIFFUSION_EPSILON {
            continue;
        }
        let index = index as usize;
        if energy[index] == 0.0 {
            active.push(index as u32);
        }
        energy[index] = energy[index].max(seed);
    }
    if active.is_empty() {
        return (Vec::new(), started.elapsed().as_secs_f64() * 1000.0);
    }

    let mut diffused = vec![0.0f32; len];
    let hops = diffusion_hops();
    for hop in 1..=hops {
        let decay = DIFFUSION_ALPHA.powi(hop as i32);
        let mut next = vec![0.0f32; len];
        let mut next_active: Vec<u32> = Vec::new();
        for &from in &active {
            let from = from as usize;
            let source_energy = energy[from];
            if source_energy < DIFFUSION_EPSILON {
                continue;
            }
            let Some(edges) = cache.graph.edges.get(from) else {
                continue;
            };
            for edge in edges {
                let to = edge.to as usize;
                if to >= len {
                    continue;
                }
                // `image_ref` 是源码里**字面写出**的文件名引用（已核实事实），不是
                // 语义推测；图像块的 n-gram 向量与代码查询本就无关，方向门控会把
                // 它一律剪掉，所以这类边不过方向门控（仍受亲和度 / ε / β 约束）。
                let gate = if edge.kind == EdgeKind::ImageRef {
                    1.0
                } else {
                    directional_gate(cache, from, to, anchors)
                };
                if gate <= 0.0 {
                    continue;
                }
                let contribution = source_energy * decay * edge.kind.affinity() * gate;
                if contribution < DIFFUSION_EPSILON {
                    continue;
                }
                if next[to] == 0.0 {
                    next_active.push(to as u32);
                }
                next[to] += contribution;
            }
        }
        if next_active.is_empty() {
            break;
        }
        for &to in &next_active {
            let to = to as usize;
            if next[to] >= DIFFUSION_EPSILON {
                // 单节点能量封顶 1.0，保证扩散永远不能压过最强种子。
                diffused[to] = (diffused[to] + next[to]).min(1.0);
            }
        }
        energy = next;
        active = next_active;
    }

    let out: Vec<(u32, f32)> = diffused
        .into_iter()
        .enumerate()
        .filter(|(_, value)| *value >= DIFFUSION_EPSILON)
        .map(|(index, value)| (index as u32, value))
        .collect();
    (out, started.elapsed().as_secs_f64() * 1000.0)
}

/// 融合种子分数与扩散能量：种子按最强种子归一化，扩散节点叠加自身能量。
///
/// 来源过滤在最终名单上再执行一次 —— 扩散可能跨 `code ↔ memory` 边传播，
/// 但用户显式指定 `source` 时结果必须仍然只包含该来源。
pub(super) fn combine_seed_and_diffusion(
    cache: &VecIndexCache,
    fused: &[(i64, f32)],
    diffused: &[(u32, f32)],
    source: Option<&str>,
    limit: usize,
) -> Vec<(i64, f32)> {
    let max_seed = fused.iter().map(|(_, score)| *score).fold(0.0f32, f32::max);
    let mut scores: HashMap<i64, f32> = HashMap::with_capacity(fused.len() + diffused.len());
    if max_seed > 0.0 {
        for (chunk_id, score) in fused {
            *scores.entry(*chunk_id).or_insert(0.0) += (score / max_seed).clamp(0.0, 1.0);
        }
    } else {
        for (chunk_id, _) in fused {
            scores.entry(*chunk_id).or_insert(0.0);
        }
    }
    for (index, value) in diffused {
        if let Some(entry) = cache.entries.get(*index as usize) {
            // 扩散能量阻尼后叠加：β 防止 2 跳邻居压过原本精确命中的 Top-1 种子。
            *scores.entry(entry.chunk_id).or_insert(0.0) +=
                DIFFUSION_FUSION_BETA * value.min(1.0);
        }
    }
    let filter = source_kind_byte(source);
    let mut ranked: Vec<(i64, f32)> = scores
        .into_iter()
        .filter(|(chunk_id, _)| {
            let Some(index) = cache.chunk_index.get(chunk_id) else {
                return false;
            };
            let entry = &cache.entries[*index as usize];
            filter.map(|kind| entry.source_kind == kind).unwrap_or(true)
        })
        .collect();
    ranked.sort_by(|left, right| {
        right
            .1
            .partial_cmp(&left.1)
            .unwrap_or(Ordering::Equal)
            .then_with(|| left.0.cmp(&right.0))
    });
    ranked.truncate(limit);
    ranked
}
