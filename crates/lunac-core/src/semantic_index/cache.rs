//! 进程内紧凑向量缓存：LRU 淘汰、单飞加载锁、版本校验与失效。

use super::*;

// ── 进程内紧凑向量缓存（P95 优化的核心）─────────────────────────────

/// 数据库 + WAL 的 `(mtime, len)` 版本号；任一变化都视为缓存失效。
pub(super) type DbVersion = (u64, u64, u64, u64);

/// 一条常驻内存的紧凑向量（28k chunk ≈ 9 MB）。
#[derive(Clone, Debug)]
pub(super) struct CachedChunkVec {
    /// SQLite 隐式 `rowid`（`chunk_id` 是 TEXT 主键，`rowid` 才是稳定的 i64 键）。
    pub(super) chunk_id: i64,
    /// 0 = code，1 = memory（其它值保留给未来来源）。
    pub(super) source_kind: u8,
    /// `VecIndexCache::models` 里的下标；同库可能混有内置 / ONNX / llama.cpp 向量。
    pub(super) model_slot: u8,
    pub(super) scale: f32,
    pub(super) dim: u16,
    /// `Σ data[i]²`，加载时算一次，查询时只需要 sqrt。
    pub(super) norm_sq: u32,
    /// 小写路径，参与同分稳定排序（也是「确定性」的一部分）。
    pub(super) path_lower: String,
    pub(super) data: Vec<i8>,
}

pub(super) struct VecIndexCache {
    pub(super) version: DbVersion,
    pub(super) models: Vec<String>,
    pub(super) entries: Vec<CachedChunkVec>,
    /// 内存倒排表：term hash -> `(entry 下标, 加权 tf)`，只读、常驻。
    pub(super) postings: HashMap<u64, Vec<(u32, u16)>>,
    /// 每个 entry 的原始 token 数（BM25 长度归一），与 `entries` 等长。
    pub(super) doc_len: Vec<u16>,
    /// 全库平均文档长度；空库 / 全空块时为 0。
    pub(super) avg_dl: f32,
    /// `rowid -> entries 下标`：扩散时把 RRF 的 `chunk_id` 快速映射回常驻向量。
    pub(super) chunk_index: HashMap<i64, u32>,
    /// Typed Spreading Activation 的轻量稀疏邻接图（与 `entries` 等长）。
    pub(super) graph: AdjacencyGraph,
}

/// 缓存里的一条 LRU 记录：`(Arc<VecIndexCache>, 最后一次访问时刻)`。
pub(super) type CacheSlot = (Arc<VecIndexCache>, Instant);

pub(super) fn vector_cache_map() -> &'static Mutex<HashMap<PathBuf, CacheSlot>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CacheSlot>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 每个根一把「加载锁」：缓存 miss 时只允许一个线程去 SQLite 加载，
/// 其余线程在同一把锁上等待，醒来后 double-check 缓存直接命中。
pub(super) fn vector_cache_locks() -> &'static Mutex<HashMap<PathBuf, Arc<Mutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn root_load_lock(path: &Path) -> Arc<Mutex<()>> {
    let mut locks = match vector_cache_locks().lock() {
        Ok(locks) => locks,
        Err(poisoned) => poisoned.into_inner(),
    };
    Arc::clone(
        locks
            .entry(path.to_path_buf())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    )
}

/// LRU 淘汰：把 map 收缩到最多 `limit` 条，优先删除 `last_access` 最旧的条目。
///
/// 泛型化是为了单测能直接用 `HashMap<u32, (u32, Instant)>` 验证算法本身，
/// 不必构造完整的 `VecIndexCache`；生产路径用 `CacheSlot` 实例化。
pub(super) fn evict_lru<K, V>(entries: &mut HashMap<K, (V, Instant)>, limit: usize)
where
    K: Clone + Eq + std::hash::Hash,
{
    while entries.len() > limit {
        let Some(oldest) = entries
            .iter()
            .min_by_key(|(_, (_, last_access))| *last_access)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        entries.remove(&oldest);
    }
}

/// 显式作废某个根的向量缓存（`reindex` / 删除索引后调用）。
pub fn invalidate_vector_cache(root: &Path) {
    let path = semantic_index_path(root);
    if let Ok(mut cache) = vector_cache_map().lock() {
        cache.remove(&path);
    }
}

/// 测试用：按根统计真正发生过的「从 SQLite 重新加载向量缓存」次数。
/// 按根分开，避免并行测试互相污染；release 构建里只有空实现。
#[cfg(test)]
pub(super) fn cache_load_counts() -> &'static Mutex<HashMap<PathBuf, u64>> {
    static COUNTS: OnceLock<Mutex<HashMap<PathBuf, u64>>> = OnceLock::new();
    COUNTS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
pub(super) fn cache_loads(root: &Path) -> u64 {
    cache_load_counts()
        .lock()
        .ok()
        .and_then(|counts| counts.get(&semantic_index_path(root)).copied())
        .unwrap_or(0)
}

#[cfg(test)]
pub(super) fn bump_cache_load(root: &Path) {
    if let Ok(mut counts) = cache_load_counts().lock() {
        let entry = counts.entry(semantic_index_path(root)).or_insert(0u64);
        *entry = entry.saturating_add(1);
    }
}

#[cfg(not(test))]
pub(super) fn bump_cache_load(_root: &Path) {}

/// 测试钩子：给某个根的首次 SQLite 加载注入可控延迟。
///
/// 单飞（single-flight）单测需要让多个线程真正在「缓存 miss」窗口里重叠；
/// 只靠 SQLite 自身耗时不可靠。这里按根登记一个毫秒延迟，生产构建为空实现。
#[cfg(test)]
pub(super) fn cache_load_delays() -> &'static Mutex<HashMap<PathBuf, u64>> {
    static DELAYS: OnceLock<Mutex<HashMap<PathBuf, u64>>> = OnceLock::new();
    DELAYS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
pub(super) fn set_cache_load_delay(root: &Path, delay_ms: u64) {
    let path = semantic_index_path(root);
    if let Ok(mut delays) = cache_load_delays().lock() {
        if delay_ms == 0 {
            delays.remove(&path);
        } else {
            delays.insert(path, delay_ms);
        }
    }
}

#[cfg(test)]
pub(super) fn apply_cache_load_delay(path: &Path) {
    let delay = cache_load_delays()
        .lock()
        .ok()
        .and_then(|delays| delays.get(path).copied())
        .unwrap_or(0);
    if delay > 0 {
        std::thread::sleep(Duration::from_millis(delay));
    }
}

pub(super) fn load_vector_cache(conn: &Connection, version: DbVersion) -> Result<VecIndexCache, String> {
    // `substr(content, 1, N)` 按字符切，天然落在 UTF-8 边界上；只取前 1k 字符，
    // 足够覆盖符号头 / 注释 / 主要标识符，同时把常驻内存压到最小。
    let sql = format!(
        "SELECT rowid, source_kind, model, dim, scale, vec_blob, path, symbol, \
         substr(content, 1, {BM25_CONTENT_CHARS}) FROM semantic_chunks"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| format!("准备向量缓存加载失败: {error}"))?;
    let mapped = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, f64>(4)?,
                row.get::<_, Vec<u8>>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
            ))
        })
        .map_err(|error| format!("执行向量缓存加载失败: {error}"))?;
    let mut models: Vec<String> = Vec::new();
    let mut slots: HashMap<String, u8> = HashMap::new();
    let mut entries: Vec<CachedChunkVec> = Vec::new();
    let mut postings: HashMap<u64, Vec<(u32, u16)>> = HashMap::new();
    let mut doc_len: Vec<u16> = Vec::new();
    let mut total_len: u64 = 0;
    // 建图临时元数据：`identifiers` 与 entries 等长，只在本次加载生命周期内存在。
    let mut identifiers: Vec<Vec<u64>> = Vec::new();
    let mut symbol_defs: HashMap<u64, Vec<u32>> = HashMap::new();
    let mut file_stems: HashMap<u64, Vec<u32>> = HashMap::new();
    // 图像文件名（带扩展名）哈希 -> 图像块；`image_refs` 是每个块正文里引用的图像名。
    let mut file_names: HashMap<u64, Vec<u32>> = HashMap::new();
    let mut image_refs: Vec<Vec<u64>> = Vec::new();
    let mut chunk_index: HashMap<i64, u32> = HashMap::new();
    for row in mapped {
        let (chunk_id, source_kind, model, dim, scale, blob, path, symbol, content) =
            row.map_err(|error| format!("读取向量缓存失败: {error}"))?;
        if dim <= 0 || dim > i64::from(u16::MAX) || blob.len() != dim as usize {
            continue;
        }
        let slot = match slots.get(&model) {
            Some(slot) => *slot,
            None => {
                if models.len() >= usize::from(u8::MAX) {
                    continue;
                }
                let slot = models.len() as u8;
                models.push(model.clone());
                slots.insert(model, slot);
                slot
            }
        };
        let data: Vec<i8> = blob.iter().map(|byte| *byte as i8).collect();
        let norm_sq: i64 = data.iter().map(|value| i64::from(*value) * i64::from(*value)).sum();
        let doc_idx = entries.len() as u32;
        // path / symbol 的 3x 权重让「符号命中」稳定压过「正文里提了一次」。
        let mut tf: HashMap<u64, u16> = HashMap::new();
        let mut length: u32 = 0;
        bm25_collect_doc(&mut tf, &mut length, &path, BM25_META_TF_BOOST);
        bm25_collect_doc(&mut tf, &mut length, &symbol, BM25_META_TF_BOOST);
        bm25_collect_doc(&mut tf, &mut length, &content, 1);
        bm25_flush_doc(&mut postings, doc_idx, tf);
        let length = length.min(u32::from(u16::MAX)) as u16;
        doc_len.push(length);
        total_len += u64::from(length);
        chunk_index.insert(chunk_id, doc_idx);
        // 图元数据：符号定义、文件 stem、正文标识符。
        if let Some(hash) = symbol_ident_hash(&symbol) {
            let list = symbol_defs.entry(hash).or_default();
            if list.len() < GRAPH_MAX_DEFS_PER_SYMBOL {
                list.push(doc_idx);
            }
        }
        if let Some(hash) = path_stem_hash(&path) {
            file_stems.entry(hash).or_default().push(doc_idx);
        }
        // 每个块都登记自己的**文件名哈希**：`image` 块靠它做边目标，`code` 块靠它
        // 让「引用了同目录图像的源码」也能被双向找到。
        if let Some(hash) = file_name_hash(&path) {
            let list = file_names.entry(hash).or_default();
            if list.len() < GRAPH_MAX_DEFS_PER_SYMBOL {
                list.push(doc_idx);
            }
        }
        identifiers.push(identifier_hashes(&content));
        image_refs.push(if source_kind.eq_ignore_ascii_case("code") {
            image_filename_hashes(&content)
        } else {
            Vec::new()
        });
        entries.push(CachedChunkVec {
            chunk_id,
            source_kind: source_kind_code(&source_kind),
            model_slot: slot,
            scale: scale as f32,
            dim: dim as u16,
            norm_sq: norm_sq.clamp(0, i64::from(u32::MAX)) as u32,
            path_lower: path.to_lowercase(),
            data,
        });
    }
    let avg_dl = if entries.is_empty() {
        0.0
    } else {
        total_len as f32 / entries.len() as f32
    };
    let graph = build_adjacency_graph(
        &entries,
        &identifiers,
        &symbol_defs,
        &file_stems,
        &file_names,
        &image_refs,
    );
    drop(identifiers);
    Ok(VecIndexCache {
        version,
        models,
        entries,
        postings,
        doc_len,
        avg_dl,
        chunk_index,
        graph,
    })
}

/// 取（或懒加载）某个根的向量缓存。命中时只做两次 `metadata` 调用。
///
/// 缓存 miss 走「每根一把加载锁 + 锁内 double-check」的单飞路径：并发查询同一个
/// 冷根时只有第一个线程真正读 SQLite，其余线程醒来后直接命中同一份 `Arc`。
/// 插入时按 `Instant` 最后访问时间做 LRU，进程内最多 `MAX_CACHED_ROOTS` 个根。
pub(super) fn vector_cache(root: &Path) -> Result<Arc<VecIndexCache>, String> {
    let path = semantic_index_path(root);
    let version = db_version(&path);
    if let Ok(mut cache) = vector_cache_map().lock() {
        if let Some((entry, last_access)) = cache.get_mut(&path) {
            if entry.version == version {
                *last_access = Instant::now();
                return Ok(Arc::clone(entry));
            }
        }
    }
    // 单飞：同一根只允许一个加载者；其它线程在此排队，醒来后 double-check。
    let load_lock = root_load_lock(&path);
    let _guard = load_lock
        .lock()
        .map_err(|_| "语义缓存加载锁中毒".to_string())?;
    // double-check：第一个加载者可能已经填好缓存。
    let version = db_version(&path);
    if let Ok(mut cache) = vector_cache_map().lock() {
        if let Some((entry, last_access)) = cache.get_mut(&path) {
            if entry.version == version {
                *last_access = Instant::now();
                return Ok(Arc::clone(entry));
            }
        }
    }
    #[cfg(test)]
    apply_cache_load_delay(&path);
    // 用只读连接加载：它不会跑 DDL / WAL pragma，也不改 `-wal`。
    let conn = open_store_readonly(root)?;
    let loaded = load_vector_cache(&conn, (0, 0, 0, 0))?;
    // 必须先关闭连接再读版本号：写连接关闭时的 checkpoint 会删除 `-wal`。
    drop(conn);
    let final_version = db_version(&path);
    let built = Arc::new(VecIndexCache {
        version: final_version,
        ..loaded
    });
    bump_cache_load(root);
    if let Ok(mut cache) = vector_cache_map().lock() {
        // 先腾出位置再插入：LRU 按最后一次访问时间淘汰最旧根。
        evict_lru(&mut cache, MAX_CACHED_ROOTS.saturating_sub(1));
        cache.insert(path, (Arc::clone(&built), Instant::now()));
    }
    Ok(built)
}
