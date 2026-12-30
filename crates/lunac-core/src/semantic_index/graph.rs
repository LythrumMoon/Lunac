//! 稀疏符号图：标识符哈希、边亲和度与邻接表构建。

use super::*;

/// 代码 / 记忆图的边类型。亲和度严格满足
/// `Calls / Defines > SameFile > MemoryLink > SemanticNN`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum EdgeKind {
    Calls,
    Defines,
    Imports,
    SameFile,
    MemoryLink,
    SemanticNN,
    /// 代码块正文引用了某张已索引图像（或反向）——`code <-> image` 双向边。
    ImageRef,
}

impl EdgeKind {
    pub(super) fn affinity(self) -> f32 {
        match self {
            EdgeKind::Calls => 1.0,
            EdgeKind::Defines => 0.95,
            EdgeKind::Imports => 0.85,
            EdgeKind::ImageRef => 0.75,
            EdgeKind::SameFile => 0.70,
            EdgeKind::MemoryLink => 0.55,
            EdgeKind::SemanticNN => 0.45,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct GraphEdge {
    pub(super) to: u32,
    pub(super) kind: EdgeKind,
}

/// `edges[i]` = 节点 i 的出边；建图完成后每条边列表按亲和度降序、去重并截断。
pub(super) struct AdjacencyGraph {
    pub(super) edges: Vec<Vec<GraphEdge>>,
}

impl AdjacencyGraph {
    pub(super) fn new(len: usize) -> Self {
        Self {
            edges: vec![Vec::new(); len],
        }
    }

    pub(super) fn push(&mut self, from: usize, to: usize, kind: EdgeKind) {
        if from == to {
            return;
        }
        let Some(list) = self.edges.get_mut(from) else {
            return;
        };
        if list.len() >= GRAPH_BUILD_EDGE_CAP
            && kind.affinity() < EdgeKind::ImageRef.affinity()
        {
            return;
        }
        if list
            .iter()
            .any(|edge| edge.to as usize == to && edge.kind == kind)
        {
            return;
        }
        list.push(GraphEdge {
            to: to as u32,
            kind,
        });
    }

    /// 排序 → 同目标去重（保留亲和度最高的边）→ 截断到每节点上限。
    pub(super) fn finalize(&mut self) {
        for list in &mut self.edges {
            list.sort_by(|left, right| {
                right
                    .kind
                    .affinity()
                    .partial_cmp(&left.kind.affinity())
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| left.to.cmp(&right.to))
            });
            list.dedup_by(|later, earlier| later.to == earlier.to);
            list.truncate(GRAPH_MAX_EDGES_PER_NODE);
        }
    }
}

/// 从代码块正文里提取 ASCII 标识符（`snake_case` / `camelCase` 整词），
/// 去重、排序并截断。只用于建图，不进入查询热路径。
pub(super) fn identifier_hashes(text: &str) -> Vec<u64> {
    let mut out: Vec<u64> = Vec::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut Vec<u64>| {
        if run.len() >= 2 && run.chars().any(|ch| ch.is_ascii_alphabetic()) {
            out.push(fnv1a_64(run.as_bytes()));
        }
        run.clear();
    };
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            run.push(ch.to_ascii_lowercase());
        } else {
            flush(&mut run, &mut out);
        }
    }
    flush(&mut run, &mut out);
    out.sort_unstable();
    out.dedup();
    if out.len() > GRAPH_MAX_IDENTIFIERS {
        out.truncate(GRAPH_MAX_IDENTIFIERS);
    }
    out
}

/// 符号名 → 哈希；只接受真正的标识符（`lines:1-2` / `handler#2` 这类切片标签返回 None）。
pub(super) fn symbol_ident_hash(symbol: &str) -> Option<u64> {
    let lower = symbol.trim().to_ascii_lowercase();
    if lower.len() < 2
        || !lower
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        || !lower.chars().any(|ch| ch.is_ascii_alphabetic())
    {
        return None;
    }
    Some(fnv1a_64(lower.as_bytes()))
}

/// 文件 stem（小写、无扩展名）的哈希；太短的 stem（`a` / `db`）跳过，避免泛匹配。
pub(super) fn path_stem_hash(path: &str) -> Option<u64> {
    let file = path.rsplit('/').next().unwrap_or(path);
    let stem = file.split('.').next().unwrap_or(file).to_ascii_lowercase();
    if stem.len() < 4 || !stem.chars().any(|ch| ch.is_ascii_alphabetic()) {
        return None;
    }
    Some(fnv1a_64(stem.as_bytes()))
}

/// 图像文件的**文件名**（含扩展名、小写）哈希：`assets/tray_icon.png` → `tray_icon.png`。
///
/// 太短的（`a.png`）或无扩展名的返回 None，避免泛匹配。
pub(super) fn file_name_hash(path: &str) -> Option<u64> {
    let file = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if file.len() < 5 || !file.contains('.') {
        return None;
    }
    Some(fnv1a_64(file.as_bytes()))
}

/// 直接从代码块正文里提取「以图像扩展名结尾的文件名」的哈希。
///
/// 只做字节扫描，零依赖：`src="./assets/tray_icon.png"` 会得到 `tray_icon.png`。
pub(super) fn image_filename_hashes(text: &str) -> Vec<u64> {
    const ALLOWED: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789._-";
    let bytes = text.as_bytes();
    let mut out: Vec<u64> = Vec::new();
    let mut start: Option<usize> = None;
    for (index, byte) in bytes.iter().enumerate() {
        let lower = byte.to_ascii_lowercase();
        if ALLOWED.contains(&lower) {
            if start.is_none() {
                start = Some(index);
            }
            continue;
        }
        if let Some(from) = start.take() {
            push_image_name_token(&bytes[from..index], &mut out);
        }
    }
    if let Some(from) = start {
        push_image_name_token(&bytes[from..], &mut out);
    }
    out.sort_unstable();
    out.dedup();
    if out.len() > GRAPH_MAX_IDENTIFIERS {
        out.truncate(GRAPH_MAX_IDENTIFIERS);
    }
    out
}

/// 单个词元（已只含 `[a-z0-9._-]`）→ 图像文件名哈希（仅当扩展名是图像）。
pub(super) fn push_image_name_token(token: &[u8], out: &mut Vec<u64>) {
    let lower = token.to_ascii_lowercase();
    if lower.len() < 5 || !is_image_file_name(&lower) {
        return;
    }
    out.push(fnv1a_64(&lower));
}

/// 文件名（小写字节）是否以图像扩展名结尾。
pub(super) fn is_image_file_name(name: &[u8]) -> bool {
    let Some(dot) = name.iter().rposition(|byte| *byte == b'.') else {
        return false;
    };
    let ext = &name[dot + 1..];
    IMAGE_EXTS
        .iter()
        .any(|item| item.as_bytes().eq_ignore_ascii_case(ext))
}

/// 通用泛标识符的跨文件文档频率阈值：DF ≥ 20 的标识符（`new` / `init` / `run` /
/// `state` / `handle` / `get` / `set` / `default` 这类泛名）不建伪 `Calls` 边。
///
/// 这类符号几乎每个文件都在用，`Calls` 边只会把扩散能量摊到与查询无关的
/// 「谁都在调」的块上，还会挤占每节点有限的出边配额；`Defines` / `Imports` /
/// `ImageRef` 的口径保持不变。
pub(super) const GRAPH_GENERIC_SYMBOL_DF: u32 = 20;

/// 每个 ASCII 标识符在多少个**不同文件**里出现过（文档频率 DF）。
///
/// 按小写路径分组后每个文件只累加一次：同一文件里出现 100 次也只算 1，
/// 所以阈值衡量的是「这个符号有多泛」，而不是「它被写了几遍」。
pub(super) fn identifier_document_frequency(
    by_path: &HashMap<&str, Vec<u32>>,
    identifiers: &[Vec<u64>],
) -> HashMap<u64, u32> {
    let mut df: HashMap<u64, u32> = HashMap::new();
    let mut seen: HashSet<u64> = HashSet::new();
    for group in by_path.values() {
        seen.clear();
        for &index in group {
            let Some(ids) = identifiers.get(index as usize) else {
                continue;
            };
            seen.extend(ids.iter().copied());
        }
        for id in &seen {
            *df.entry(*id).or_insert(0) += 1;
        }
    }
    df
}

/// 单个文件的稀疏边：`same_file` 相邻块 + 正文标识符 ↔ 符号定义 / 文件 stem
/// （`calls` / `defines` / `imports`）+ 代码正文里的图像文件名引用（`image_ref`）。
///
/// 只处理 `group` 这个文件自己的块，其它文件的边完全不受影响 —— 全量建图与
/// 单文件增量更新共用同一条路径，所以增量更新时「重算变更文件的邻接边」就是
/// 拿新的块下标再调一次本函数。
#[allow(clippy::too_many_arguments)]
pub(super) fn add_file_edges(
    graph: &mut AdjacencyGraph,
    group: &[u32],
    identifiers: &[Vec<u64>],
    symbol_defs: &HashMap<u64, Vec<u32>>,
    file_stems: &HashMap<u64, Vec<u32>>,
    file_names: &HashMap<u64, Vec<u32>>,
    image_refs: &[Vec<u64>],
    symbol_df: &HashMap<u64, u32>,
) {
    // ── same_file：同文件的相邻块双向连接 ──
    for pair in group.windows(2) {
        let left = pair[0] as usize;
        let right = pair[1] as usize;
        graph.push(left, right, EdgeKind::SameFile);
        graph.push(right, left, EdgeKind::SameFile);
    }

    for &index in group {
        let index = index as usize;
        // ── calls / defines / imports：正文标识符 ↔ 符号定义 / 文件 stem ──
        if let Some(ids) = identifiers.get(index) {
            for id in ids {
                let generic = symbol_df.get(id).copied().unwrap_or(0) >= GRAPH_GENERIC_SYMBOL_DF;
                if let Some(defs) = symbol_defs.get(id) {
                    for &def in defs {
                        let def = def as usize;
                        if def == index {
                            continue;
                        }
                        // 泛标识符（DF ≥ 阈值）不建伪 `Calls`，只保留 `Defines`。
                        if !generic {
                            graph.push(index, def, EdgeKind::Calls);
                        }
                        graph.push(def, index, EdgeKind::Defines);
                    }
                }
                if let Some(targets) = file_stems.get(id) {
                    for &target in targets {
                        let target = target as usize;
                        if target != index {
                            graph.push(index, target, EdgeKind::Imports);
                        }
                    }
                }
            }
        }
        // ── image_ref：代码块正文里出现了已索引图像的文件名（双向） ──
        if let Some(refs) = image_refs.get(index) {
            for hash in refs {
                let Some(targets) = file_names.get(hash) else {
                    continue;
                };
                for &target in targets {
                    let target = target as usize;
                    if target == index {
                        continue;
                    }
                    graph.push(index, target, EdgeKind::ImageRef);
                    graph.push(target, index, EdgeKind::ImageRef);
                }
            }
        }
    }
}

/// 在缓存加载时构建轻量稀疏双层邻接图：
///
///   · `same_file`：同一路径的相邻块双向连接；
///   · `calls` / `defines` / `imports`：正文标识符与其它块符号定义 / 文件 stem 匹配；
///   · `memory_link` / `semantic_nn`：`memory` 块在确定性候选窗口里的 top-M 近邻。
///
/// 所有边都会在建图末尾按亲和度排序、去重并截断，保证每节点 O(1) 出度。
pub(super) fn build_adjacency_graph(
    entries: &[CachedChunkVec],
    identifiers: &[Vec<u64>],
    symbol_defs: &HashMap<u64, Vec<u32>>,
    file_stems: &HashMap<u64, Vec<u32>>,
    file_names: &HashMap<u64, Vec<u32>>,
    image_refs: &[Vec<u64>],
) -> AdjacencyGraph {
    let mut graph = AdjacencyGraph::new(entries.len());

    // ── 按小写路径分组：same_file 与跨文件的 calls / defines / imports / image_ref ──
    let mut by_path: HashMap<&str, Vec<u32>> = HashMap::new();
    for (index, entry) in entries.iter().enumerate() {
        by_path
            .entry(entry.path_lower.as_str())
            .or_default()
            .push(index as u32);
    }
    // 建 calls 边之前先算跨文件 DF：DF ≥ GRAPH_GENERIC_SYMBOL_DF 的泛标识符过滤掉。
    let symbol_df = identifier_document_frequency(&by_path, identifiers);
    for group in by_path.values() {
        add_file_edges(
            &mut graph,
            group,
            identifiers,
            symbol_defs,
            file_stems,
            file_names,
            image_refs,
            &symbol_df,
        );
    }

    // ── memory_link / semantic_nn：memory 块的确定性 top-M 近邻 ──
    let n = entries.len();
    if n > 1 {
        let window = MEMORY_NN_WINDOW.min(n);
        let stride = (n / window).max(1);
        for (index, entry) in entries.iter().enumerate() {
            if entry.source_kind != 1 {
                continue;
            }
            let mut best: Vec<(f32, u32)> = Vec::with_capacity(window);
            for step in 1..=window {
                let candidate = (index + step * stride) % n;
                if candidate == index {
                    continue;
                }
                let other = &entries[candidate];
                let similarity = cosine_i8_slice(
                    &entry.data,
                    entry.norm_sq,
                    &other.data,
                    other.norm_sq,
                );
                if similarity > 0.0 {
                    best.push((similarity, candidate as u32));
                }
            }
            if best.len() > MEMORY_NN_M {
                best.select_nth_unstable_by(MEMORY_NN_M, |left, right| {
                    right
                        .0
                        .partial_cmp(&left.0)
                        .unwrap_or(Ordering::Equal)
                        .then_with(|| left.1.cmp(&right.1))
                });
                best.truncate(MEMORY_NN_M);
            }
            for (_, candidate) in best {
                let kind = if entries[candidate as usize].source_kind == 1 {
                    EdgeKind::MemoryLink
                } else {
                    EdgeKind::SemanticNN
                };
                graph.push(index, candidate as usize, kind);
                graph.push(candidate as usize, index, kind);
            }
        }
    }

    graph.finalize();
    graph
}
