//! 单元测试：建库 / 缓存 / BM25 / 扩散 / 评测的真实 SQLite 与向量路径覆盖。

use super::*;
use crate::semantic_index::eval::hit_matches;
use std::time::SystemTime;

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "lunac-semantic-{}-{}-{}",
        std::process::id(),
        tag,
        nanos
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn write_file(root: &Path, rel: &str, content: &str) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    fs::write(&path, content).expect("write fixture");
    path
}

/// 写一个最小合法 PNG（仅签名 + IHDR，宽高写在 16..24），供图像索引单测用。
fn write_png(root: &Path, rel: &str, width: u32, height: u32) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    let mut bytes: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    bytes.extend_from_slice(&[0, 0, 0, 13]);
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
    fs::write(&path, &bytes).expect("write png fixture");
    path
}

#[test]
fn ast_chunking_uses_symbol_boundaries_for_rust_and_ts() {
    let root = temp_dir("ast");
    let rust = write_file(
        &root,
        "src/audio.rs",
        "pub fn recover_audio_device() {\n    // 虚拟声卡提权报错修复\n    let rate = 48_000;\n    let _ = rate;\n}\n\npub struct AudioState {\n    pub rate: u32,\n}\n",
    );
    let ts = write_file(
        &root,
        "src/window.ts",
        "export function stepTrack(id: string) {\n  return id.trim();\n}\n\nexport class MusicWindow {\n  stepTrack() {\n    return 1;\n  }\n}\n",
    );

    let rust_chunks = chunk_source_file(&rust, "src/audio.rs").expect("rust chunks");
    let rust_symbols: Vec<&str> = rust_chunks.iter().map(|c| c.symbol.as_str()).collect();
    assert!(
        rust_symbols.contains(&"recover_audio_device"),
        "{rust_symbols:?}"
    );
    assert!(rust_symbols.contains(&"AudioState"), "{rust_symbols:?}");
    let recover = rust_chunks
        .iter()
        .find(|chunk| chunk.symbol == "recover_audio_device")
        .expect("recover chunk");
    assert_eq!(recover.start_line, 1);
    assert_eq!(recover.end_line, 5);
    assert!(recover.content.contains("虚拟声卡提权报错修复"));
    assert!(
        !recover.content.contains("AudioState"),
        "AST 切片不能串到下一个符号"
    );

    let ts_chunks = chunk_source_file(&ts, "src/window.ts").expect("ts chunks");
    let ts_symbols: Vec<&str> = ts_chunks.iter().map(|c| c.symbol.as_str()).collect();
    assert!(ts_symbols.contains(&"stepTrack"), "{ts_symbols:?}");
    assert!(ts_symbols.contains(&"MusicWindow"), "{ts_symbols:?}");
    // 非 AST 语言必须回退行窗口，而不是直接丢弃。
    let text = write_file(&root, "notes.md", "# 记录\n\n- 音频防爆音平滑\n");
    let text_chunks = chunk_source_file(&text, "notes.md").expect("text chunks");
    assert_eq!(text_chunks.len(), 1);
    assert!(text_chunks[0].symbol.starts_with("lines:"));
    let _ = fs::remove_dir_all(&root);
}

/// S2-P2：符号块首行带 `// symbol: <kind> <name> (Lstart-Lend)` 元信息，
/// 行号区间仍是真实源码行；无符号的纯文本 / Markdown 优雅回退行窗口（不带元信息头）。
#[test]
fn symbol_chunks_carry_meta_header_and_text_falls_back() {
    let root = temp_dir("ast-meta");
    let rust = write_file(
        &root,
        "src/audio.rs",
        "pub fn recover_audio_device() {\n    let _ = 1;\n}\n\npub struct AudioState {\n    pub rate: u32,\n}\n",
    );
    let chunks = chunk_source_file(&rust, "src/audio.rs").expect("rust chunks");
    let recover = chunks
        .iter()
        .find(|chunk| chunk.symbol == "recover_audio_device")
        .expect("recover chunk");
    assert_eq!((recover.start_line, recover.end_line), (1, 3));
    assert!(
        recover
            .content
            .starts_with("// symbol: function recover_audio_device (L1-L3)\n"),
        "{:?}",
        recover.content
    );
    assert!(recover.content.contains("let _ = 1;"));
    let state = chunks
        .iter()
        .find(|chunk| chunk.symbol == "AudioState")
        .expect("state chunk");
    assert!(
        state
            .content
            .starts_with("// symbol: struct AudioState (L5-L7)\n"),
        "{:?}",
        state.content
    );
    assert!(state.content.chars().count() <= MAX_CHUNK_CHARS);

    // 纯文本 / 配置：没有符号 ⇒ 回退行窗口，正文不得出现符号元信息头。
    let notes = write_file(&root, "docs/notes.md", "# 标题\n\n- 一条记录\n");
    let fallback = chunk_source_file(&notes, "docs/notes.md").expect("notes chunks");
    assert!(!fallback.is_empty());
    assert!(fallback.iter().all(|chunk| chunk.symbol.starts_with("lines:")));
    assert!(fallback
        .iter()
        .all(|chunk| !chunk.content.contains("// symbol:")));
    let _ = fs::remove_dir_all(&root);
}

fn has_bm25_term(tokens: &[u64], term: &str) -> bool {
    tokens.contains(&fnv1a_64(term.as_bytes()))
}

#[test]
fn bm25_tokenizer_splits_camel_snake_and_cjk_bigrams() {
    let camel = bm25_tokenize("createLogonTask");
    assert!(has_bm25_term(&camel, "createlogontask"), "{camel:?}");
    assert!(has_bm25_term(&camel, "create"), "{camel:?}");
    assert!(has_bm25_term(&camel, "logon"), "{camel:?}");
    assert!(has_bm25_term(&camel, "task"), "{camel:?}");

    let snake = bm25_tokenize("auto_start");
    assert!(has_bm25_term(&snake, "auto_start"), "{snake:?}");
    assert!(has_bm25_term(&snake, "auto"), "{snake:?}");
    assert!(has_bm25_term(&snake, "start"), "{snake:?}");

    let cjk = bm25_tokenize("虚拟声卡");
    assert!(has_bm25_term(&cjk, "虚拟"), "{cjk:?}");
    assert!(has_bm25_term(&cjk, "拟声"), "{cjk:?}");
    assert!(has_bm25_term(&cjk, "声卡"), "{cjk:?}");
    // 孤立单字 CJK 也要可索引。
    assert!(has_bm25_term(&bm25_tokenize("音"), "音"));
    // 纯分隔符不产生任何 term。
    assert!(bm25_tokenize("   ---  ").is_empty());
}

#[test]
fn bm25_metadata_boost_ranks_symbol_hits_above_body_mentions() {
    let root = temp_dir("bm25-boost");
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    write_file(
        &workspace,
        "src/symbol_hit.rs",
        "pub fn logon_task_impl() {\n    let _ = 1;\n}\n",
    );
    write_file(
        &workspace,
        "src/body_hit.rs",
        "pub fn unrelated_body() {\n    // logon task 只在正文里提了一次\n}\n",
    );
    index_workspace(&root, &workspace).expect("index workspace");

    let cache = vector_cache(&root).expect("vector cache");
    let hits = bm25_search_ram(&cache, "logon task", None, 5);
    assert!(hits.len() >= 2, "两条块都必须被召回: {hits:?}");

    let conn = open_store(&root).expect("store");
    let symbol_rowid: i64 = conn
        .query_row(
            "SELECT rowid FROM semantic_chunks WHERE symbol = 'logon_task_impl'",
            [],
            |row| row.get(0),
        )
        .expect("symbol rowid");
    let body_rowid: i64 = conn
        .query_row(
            "SELECT rowid FROM semantic_chunks WHERE symbol = 'unrelated_body'",
            [],
            |row| row.get(0),
        )
        .expect("body rowid");
    assert_eq!(hits[0], symbol_rowid, "symbol 3x 加权必须排第一: {hits:?}");
    let symbol_pos = hits.iter().position(|id| *id == symbol_rowid).unwrap();
    let body_pos = hits.iter().position(|id| *id == body_rowid).unwrap();
    assert!(symbol_pos < body_pos, "{hits:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn incremental_index_skips_unchanged_files_by_mtime() {
    let root = temp_dir("incremental");
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let file = write_file(
        &workspace,
        "src/lib.rs",
        "pub fn alpha() {\n    let _ = 1;\n}\n",
    );

    let first = index_workspace(&root, &workspace).expect("first index");
    assert_eq!(first.files_indexed, 1);
    assert!(first.chunks_indexed >= 1);

    let second = index_workspace(&root, &workspace).expect("second index");
    assert_eq!(second.files_indexed, 0, "未修改文件必须跳过");
    assert_eq!(second.chunks_indexed, 0);
    assert!(second.files_skipped >= 1);

    // mtime 是秒级口径，等一秒再改，确保增量分支真的被触发。
    std::thread::sleep(Duration::from_millis(1_100));
    fs::write(
        &file,
        "pub fn alpha() {\n    let _ = 1;\n}\n\npub fn beta() {\n    let _ = 2;\n}\n",
    )
    .expect("modify fixture");
    let third = index_workspace(&root, &workspace).expect("third index");
    assert_eq!(third.files_indexed, 1);
    assert_eq!(third.chunks_indexed, 2, "修改后应重建该文件的全部符号块");

    let conn = Connection::open(semantic_index_path(&root)).expect("open store");
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM semantic_chunks WHERE path = 'src/lib.rs'",
            [],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(count, 2, "旧分块必须被替换，不能重复堆叠");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cache_first_sha256_verification_hit_miss_corrupt() {
    let miss_root = temp_dir("probe-miss");
    let miss = probe_embedding_model(&miss_root);
    assert!(!miss.model_loaded);
    assert!(!miss.model_cache_hit);
    assert_eq!(miss.model_id, mind_embed::BUILTIN_MODEL);

    let hit_root = temp_dir("probe-hit");
    let model_dir = crate::paths::embedding_models_dir(&hit_root);
    fs::create_dir_all(&model_dir).expect("model dir");
    let weights = model_dir.join("model.bin");
    fs::write(&weights, b"deterministic-embedding-weights").expect("weights");
    let digest = sha256_file(&weights).expect("sha");
    fs::write(
        model_dir.join("manifest.json"),
        serde_json::to_string(&json!({
            "model_id": "bge-small-zh-v1.5-i8",
            "file": "model.bin",
            "sha256": digest,
            "dim": 512,
        }))
        .expect("manifest json"),
    )
    .expect("manifest");
    let hit = probe_embedding_model(&hit_root);
    assert!(hit.model_loaded, "{hit:?}");
    assert!(hit.model_cache_hit, "{hit:?}");
    assert_eq!(hit.model_id, "bge-small-zh-v1.5-i8");

    // 命中后权重被截断 / 改写：进程内缓存必须按权重版本立即失效。
    fs::write(&weights, b"corrupt").expect("corrupt weights");
    let after_corruption = probe_embedding_model(&hit_root);
    assert!(!after_corruption.model_loaded, "{after_corruption:?}");
    assert!(!after_corruption.model_cache_hit, "{after_corruption:?}");
    fs::write(&weights, b"deterministic-embedding-weights").expect("restore weights");
    let restored = probe_embedding_model(&hit_root);
    assert!(restored.model_loaded, "{restored:?}");
    assert!(restored.model_cache_hit, "{restored:?}");

    let corrupt_root = temp_dir("probe-corrupt");
    let corrupt_dir = crate::paths::embedding_models_dir(&corrupt_root);
    fs::create_dir_all(&corrupt_dir).expect("model dir");
    fs::write(corrupt_dir.join("model.bin"), b"corrupted").expect("weights");
    fs::write(
        corrupt_dir.join("manifest.json"),
        serde_json::to_string(&json!({
            "model_id": "bge-small-zh-v1.5-i8",
            "file": "model.bin",
            "sha256": "0".repeat(64),
            "dim": 512,
        }))
        .expect("manifest json"),
    )
    .expect("manifest");
    let corrupt = probe_embedding_model(&corrupt_root);
    assert!(!corrupt.model_loaded, "{corrupt:?}");
    assert!(!corrupt.model_cache_hit, "{corrupt:?}");
    assert_eq!(corrupt.model_id, mind_embed::BUILTIN_MODEL);
    let _ = fs::remove_dir_all(&miss_root);
    let _ = fs::remove_dir_all(&hit_root);
    let _ = fs::remove_dir_all(&corrupt_root);
}

#[test]
fn chinese_natural_language_query_prefers_hybrid() {
    let root = temp_dir("chinese");
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    write_file(
        &workspace,
        "src/audio.rs",
        "pub fn recover_audio_device() {\n    // 虚拟声卡提权报错修复：启动时检测 audiodg 许可并降级采样率，避免爆音。\n    let rate = 48_000;\n    let _ = rate;\n}\n",
    );
    write_file(
        &workspace,
        "src/music.rs",
        "pub fn list_tracks() {\n    // 扫描本地音乐目录\n}\n",
    );
    index_workspace(&root, &workspace).expect("index workspace");

    // 口语化查询与源码字面完全不重合（注意正文用「许可」而不是查询里的「权限」，
    // 否则 bigram BM25 的纯关键词路也会因为共享 bigram 而命中）。
    let query = "声音设备权限失败怎么办";
    let keyword = keyword_search(&root, query, 5, Some("code")).expect("keyword");
    let hybrid = hybrid_search(&root, query, 5, Some("code")).expect("hybrid");
    assert!(
        keyword.is_empty(),
        "纯关键词不应命中字面不重合的代码块: {keyword:?}"
    );
    assert!(!hybrid.is_empty(), "Hybrid 必须通过同义词扩展召回");
    let target = hybrid
        .iter()
        .find(|hit| hit.symbol == "recover_audio_device")
        .expect("hybrid 应召回虚拟声卡提权块");
    assert!(target.rrf_score > 0.0);
    assert!(target.bm25_rank.is_some() || target.vec_rank.is_some());
    assert!(
        target.vec_rank.is_some() || target.bm25_rank.is_some(),
        "至少一路排名必须非空"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn hybrid_query_latency_under_sixty_ms() {
    let root = temp_dir("latency");
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    for index in 0..20 {
        write_file(
            &workspace,
            &format!("src/module_{index}.rs"),
            &format!(
                "pub fn handler_{index}(value: u32) -> u32 {{\n    // 音频防爆音平滑与向量检索 {index}\n    value + {index}\n}}\n"
            ),
        );
    }
    index_workspace(&root, &workspace).expect("index workspace");

    // 预热一次（建表 / 打开连接），随后按 M4 门禁测 5 次。
    let _ = hybrid_search(&root, "音频防爆音平滑", 5, None).expect("warmup");
    let mut latencies = Vec::new();
    for _ in 0..5 {
        let started = Instant::now();
        let hits = hybrid_search(&root, "音频防爆音平滑向量检索", 5, None).expect("query");
        latencies.push(started.elapsed().as_secs_f64() * 1000.0);
        assert!(!hits.is_empty());
    }
    latencies.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let p95 = percentile_sorted(&latencies, 0.95);
    assert!(p95 < 60.0, "查询 P95 必须 < 60 ms，实际 {p95:.2} ms");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mind_memories_are_indexed_and_searchable() {
    let root = temp_dir("memory");
    let state_dir = crate::paths::library_dir(&root);
    fs::create_dir_all(&state_dir).expect("state dir");
    let mind_path = crate::library::db_path(&root);
    {
        let conn = Connection::open(&mind_path).expect("mind db");
        conn.execute_batch(
            "CREATE TABLE mind_nodes (
                id TEXT PRIMARY KEY, kind TEXT NOT NULL, scope TEXT NOT NULL,
                title TEXT NOT NULL, body TEXT NOT NULL,
                effect_class TEXT NOT NULL, tau_hours REAL NOT NULL,
                surprise REAL NOT NULL, confidence REAL NOT NULL,
                hit_count INTEGER NOT NULL, promoted INTEGER NOT NULL,
                created_ms INTEGER NOT NULL, last_hit_ms INTEGER NOT NULL
            );",
        )
        .expect("mind schema");
        conn.execute(
            "INSERT INTO mind_nodes VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                "episode:audio-1",
                "episode",
                "ai",
                "虚拟声卡提权修复",
                "上次通过降级采样率并重启 audiodg 解决了音频设备权限失败。",
                "read_only",
                168.0,
                0.9,
                0.8,
                3,
                1,
                1_700_000_000_000i64,
                1_700_000_100_000i64,
            ],
        )
        .expect("insert node");
    }

    let report = index_mind_memories(&root).expect("index memories");
    assert_eq!(report.chunks_indexed, 1);
    let hits = hybrid_search(&root, "音频设备权限失败怎么修", 5, Some("memory"))
        .expect("memory search");
    assert!(!hits.is_empty(), "长期记忆必须能被自然语言召回");
    assert_eq!(hits[0].source_kind, "memory");
    assert!(hits[0].path.starts_with("mind://episode:audio-1"));

    // 第二轮必须走 mtime 增量跳过。
    let again = index_mind_memories(&root).expect("index memories again");
    assert_eq!(again.chunks_indexed, 0);
    assert!(again.files_skipped >= 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn fallback_is_recorded_and_query_expansion_covers_synonyms() {
    let expanded = expand_query("声音设备权限失败");
    assert!(expanded.contains("虚拟声卡"), "{expanded}");
    assert!(expanded.contains("提权报错"), "{expanded}");
    assert!(expanded.contains("audiodg"), "{expanded}");

    let root = temp_dir("fallback");
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    write_file(
        &workspace,
        "src/main.rs",
        "pub fn main() {\n    // plain entry\n}\n",
    );
    index_workspace(&root, &workspace).expect("index");
    let before = metrics(&root).fallback_to_bm25_count;
    let _ = hybrid_search(&root, "plain entry", 3, None).expect("search");
    let after = metrics(&root).fallback_to_bm25_count;
    assert!(after > before, "无外部模型时必须记录一次 BM25 降级");
    assert!(!metrics(&root).model_loaded);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn benchmark_helper_reports_keyword_vs_hybrid_recall() {
    let root = temp_dir("benchmark");
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    write_file(
        &workspace,
        "src/audio.rs",
        "pub fn recover_audio_device() {\n    // 虚拟声卡提权报错修复，音频防爆音平滑\n}\n",
    );
    write_file(
        &workspace,
        "src/mind.rs",
        "pub fn mind_recall_entry() {\n    // 长期记忆检索入口\n}\n",
    );
    let report = run_eval_benchmark(&root, &workspace).expect("benchmark");
    assert_eq!(report["ok"], true);
    assert!(report["cases"].as_array().map(Vec::len).unwrap_or(0) >= 5);
    assert!(report["hybrid_top5_recall"].as_f64().unwrap_or(0.0) >= 0.0);
    let p95 = report["query_latency_p95_ms"].as_f64().unwrap_or(0.0);
    assert!(p95 < 60.0, "benchmark P95 必须 < 60 ms，实际 {p95}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn vector_cache_is_loaded_once_and_refreshed_after_reindex() {
    let root = temp_dir("vec-cache");
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    write_file(
        &workspace,
        "src/audio.rs",
        "pub fn tune_audio_buffer() {\n    // 音频防爆音平滑 v1\n}\n",
    );
    index_workspace(&root, &workspace).expect("first index");
    // 第一次查询触发缓存加载。
    let _ = hybrid_search(&root, "音频防爆音平滑", 5, None).expect("first search");
    let db_path = semantic_index_path(&root);
    let cached_rows = vector_cache_map()
        .lock()
        .expect("cache")
        .get(&db_path)
        .map(|entry| entry.0.entries.len())
        .unwrap_or(0);
    assert!(cached_rows >= 1, "首次查询必须把向量装满进程内缓存");

    // 第二次查询：缓存版本命中，不再回 SQLite 读 vec_blob。
    let _ = hybrid_search(&root, "音频防爆音平滑", 5, None).expect("second search");
    let again = vector_cache_map()
        .lock()
        .expect("cache")
        .get(&db_path)
        .map(|entry| entry.0.entries.len())
        .unwrap_or(0);
    assert_eq!(again, cached_rows);

    // 改写文件后 reindex 必须显式失效并重建缓存，检索到新内容。
    std::thread::sleep(Duration::from_millis(1_100));
    write_file(
        &workspace,
        "src/audio.rs",
        "pub fn tune_audio_buffer() {\n    // 音频防爆音平滑 v2 freshly rebuilt marker\n}\n",
    );
    reindex(&root, &workspace).expect("reindex");
    let hits = hybrid_search(&root, "freshly rebuilt marker", 5, None).expect("search after");
    assert!(
        hits.iter().any(|hit| hit.snippet.contains("freshly")),
        "reindex 后必须命中新内容: {hits:?}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn warm_hybrid_search_hits_vector_cache_without_reloading() {
    let root = temp_dir("warm-vec-cache");
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    write_file(
        &workspace,
        "src/audio.rs",
        "pub fn tune_audio_buffer() {\n    // 音频防爆音平滑 warm cache marker\n}\n",
    );
    index_workspace(&root, &workspace).expect("index");
    assert_eq!(cache_loads(&root), 0, "建库阶段不应加载向量缓存");

    // 第一次查询：缓存未命中，从 SQLite 加载一次。
    let _ = hybrid_search(&root, "音频防爆音平滑", 5, None).expect("first search");
    assert_eq!(cache_loads(&root), 1, "首次查询必须且只能加载一次");

    // 后续 5 次热查询必须 100% 命中 RAM 缓存，版本号不能被读连接的 WAL 改动打穿。
    for round in 0..5 {
        let hits = hybrid_search(&root, "音频防爆音平滑", 5, None).expect("warm search");
        assert!(!hits.is_empty(), "第 {round} 次热查询必须有命中");
        assert_eq!(
            cache_loads(&root),
            1,
            "热查询必须命中缓存，第 {round} 次不能重新加载"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn lru_cache_evicts_least_recently_used_roots() {
    let now = Instant::now();
    let mut map: HashMap<u32, (u32, Instant)> = HashMap::new();
    for index in 0..(MAX_CACHED_ROOTS_LIMIT as u32 + 2) {
        // index 越大越新：0 最旧，5 最新。
        map.insert(
            index,
            (index, now - Duration::from_secs(100 - u64::from(index))),
        );
    }
    evict_lru(&mut map, MAX_CACHED_ROOTS_LIMIT);
    assert_eq!(map.len(), MAX_CACHED_ROOTS_LIMIT);
    assert!(!map.contains_key(&0), "最旧根必须被淘汰");
    assert!(!map.contains_key(&1), "第二旧根必须被淘汰");
    assert!(map.contains_key(&2) && map.contains_key(&5));

    // 触碰 2 之后它必须被“救活”，下一轮淘汰换成 3。
    if let Some(entry) = map.get_mut(&2) {
        entry.1 = now;
    }
    map.insert(6, (6, now - Duration::from_secs(1)));
    evict_lru(&mut map, MAX_CACHED_ROOTS_LIMIT);
    assert!(map.contains_key(&2), "刚访问过的根不能被淘汰");
    assert!(!map.contains_key(&3), "淘汰应转移到当前最旧根");
    assert_eq!(map.len(), MAX_CACHED_ROOTS_LIMIT);
}

#[test]
fn concurrent_cache_miss_loads_sqlite_once() {
    let root = temp_dir("single-flight");
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    write_file(
        &workspace,
        "src/audio.rs",
        "pub fn tune_audio_buffer() {\n    // 音频防爆音平滑 single flight\n}\n",
    );
    index_workspace(&root, &workspace).expect("index");
    assert_eq!(cache_loads(&root), 0, "建库阶段不加载向量缓存");

    // 注入可控延迟，让 8 个线程真正在冷缓存窗口里重叠。
    set_cache_load_delay(&root, 150);
    let barrier = Arc::new(std::sync::Barrier::new(8));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let root = root.clone();
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            let hits = hybrid_search(&root, "音频防爆音平滑", 3, None).expect("search");
            assert!(!hits.is_empty());
        }));
    }
    for handle in handles {
        handle.join().expect("worker thread");
    }
    set_cache_load_delay(&root, 0);
    assert_eq!(
        cache_loads(&root),
        1,
        "并发冷查询必须单飞：只能有一个线程真正读 SQLite"
    );
    let _ = fs::remove_dir_all(&root);
}

/// A/B 对照开关：`LUNAC_SEMANTIC_DIFFUSION_HOPS=0` 必须被接受为「关闭扩散」，
/// 非法值退回默认 2，超过上限夹到 3。
///
/// 这里只测纯解析函数、不真的写进程环境变量：单测并行跑，`set_var` 会与
/// `spreading_activation_pulls_called_symbol_from_another_file` 等用例互相干扰。
/// 真实 `hybrid_search` 在 hops=0 时跳过扩散由 `tests/ink_diffusion_ab.rs` 实机覆盖。
#[test]
fn diffusion_hops_switch_accepts_zero_and_clamps_upper_bound() {
    assert_eq!(parse_diffusion_hops(None), DIFFUSION_DEFAULT_HOPS);
    assert_eq!(parse_diffusion_hops(Some("0")), 0);
    assert_eq!(parse_diffusion_hops(Some(" 1 ")), 1);
    assert_eq!(parse_diffusion_hops(Some("2")), 2);
    assert_eq!(parse_diffusion_hops(Some("3")), 3);
    assert_eq!(parse_diffusion_hops(Some("9")), DIFFUSION_MAX_HOPS);
    assert_eq!(parse_diffusion_hops(Some("abc")), DIFFUSION_DEFAULT_HOPS);
    assert_eq!(parse_diffusion_hops(Some("-1")), DIFFUSION_DEFAULT_HOPS);
}

/// 多跳扩散：查询只命中 `entry.rs`；`entry.rs` 调用 `worker.rs` 里定义的
/// `process_payload`，两文件不共享查询关键词。墨滴扩散必须把 worker 带进 top 结果。
#[test]
fn spreading_activation_pulls_called_symbol_from_another_file() {
    let root = temp_dir("diffusion");
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    write_file(
        &workspace,
        "src/entry.rs",
        "pub fn handle_request() {\n    // 音频防爆音平滑入口\n    process_payload(); process_payload(); process_payload();\n}\n",
    );
    write_file(
        &workspace,
        "src/worker.rs",
        "pub fn process_payload() {\n    let value = 42;\n    let _ = value;\n}\n",
    );
    write_file(
        &workspace,
        "src/unrelated.rs",
        "pub fn unrelated_helper() {\n    let value = 7;\n    let _ = value;\n}\n",
    );
    index_workspace(&root, &workspace).expect("index");

    let query = "音频防爆音平滑";
    let keyword = keyword_search(&root, query, 5, Some("code")).expect("keyword");
    assert!(
        !keyword.iter().any(|hit| hit.path.ends_with("worker.rs")),
        "纯关键词不应召回不共享关键词的 worker: {keyword:?}"
    );

    let hybrid = hybrid_search(&root, query, 5, Some("code")).expect("hybrid");
    let position = hybrid
        .iter()
        .position(|hit| hit.path.ends_with("worker.rs"))
        .expect("扩散必须把 worker.rs 带进 top 结果");
    assert!(position < 5, "worker.rs 必须在 top-5 内: {hybrid:?}");
    let worker = &hybrid[position];
    assert!(
        worker.bm25_rank.is_none(),
        "worker 与查询无字面重合，BM25 排名必须为空: {worker:?}"
    );

    let metrics = metrics(&root);
    assert!(
        metrics.diffusion_latency_ms.is_finite() && metrics.diffusion_latency_ms >= 0.0,
        "扩散耗时必须被记录: {metrics:?}"
    );
    assert!(
        metrics.diffusion_latency_ms < 60.0,
        "扩散耗时必须远低于硬门禁: {metrics:?}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn image_files_are_indexed_and_searchable_with_image_source() {
    let root = temp_dir("image-source");
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    write_png(&workspace, "assets/mascot-cat.png", 512, 512);
    write_png(&workspace, "assets/tray_icon.png", 32, 32);
    write_file(
        &workspace,
        "assets/mascot-cat.png.ocr.txt",
        "一只趴在键盘上的橘色猫咪吉祥物\n",
    );
    let report = index_workspace(&root, &workspace).expect("index");
    assert!(
        report.files_indexed >= 2,
        "两张 PNG 必须被索引: {report:?}"
    );

    // source = image 只能命中图像块，并且要能带回文件名 + 宽高 + sidecar 文本。
    let hits = hybrid_search(&root, "mascot cat 吉祥物", 10, Some("image"))
        .expect("image search");
    assert!(!hits.is_empty(), "source=image 必须能命中图像块");
    assert!(
        hits.iter().all(|hit| hit.source_kind == "image"),
        "source=image 的结果必须全是 image 块: {hits:?}"
    );
    let mascot = hits
        .iter()
        .find(|hit| hit.path.ends_with("mascot-cat.png"))
        .expect("mascot-cat.png 必须被命中");
    let snippet = mascot.snippet.to_lowercase();
    assert!(
        snippet.contains("512x512"),
        "PNG 文件头宽高必须写进元信息正文: {mascot:?}"
    );
    assert!(
        mascot.symbol.eq_ignore_ascii_case("mascot-cat.png"),
        "图像块的 symbol 必须是文件名: {mascot:?}"
    );
    assert!(
        snippet.contains("image"),
        "图像块正文必须是图像元信息: {mascot:?}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn code_reference_to_image_is_pulled_in_by_ink_diffusion() {
    let root = temp_dir("image-edge");
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    write_png(&workspace, "assets/hero-banner.png", 1600, 400);
    // 代码块里只出现图像文件名，不含图像正文的任何词。
    write_file(
        &workspace,
        "src/Banner.tsx",
        "export function layoutSplashStrip() {\n    return <img src=\"./assets/hero-banner.png\" alt=\"\" />;\n}\n",
    );
    write_file(
        &workspace,
        "src/unrelated.tsx",
        "export function Misc() {\n    return null;\n}\n",
    );
    index_workspace(&root, &workspace).expect("index");

    // 搜代码功能词：种子在 Banner.tsx，水墨治 code <-> image 边渗透到图像块。
    let hits = hybrid_search(&root, "layoutSplashStrip", 10, None).expect("hybrid");
    assert!(
        hits.iter().any(|hit| hit.path.ends_with("Banner.tsx")),
        "种子代码块必须被命中: {hits:?}"
    );
    let image = hits
        .iter()
        .find(|hit| hit.path.ends_with("hero-banner.png"));
    assert!(
        image.is_some(),
        "水墨渗透必须沿代码引用图边拉回 hero-banner.png: {hits:?}"
    );
    let image = image.expect("image hit");
    assert_eq!(image.source_kind, "image");
    assert!(
        image.bm25_rank.is_none(),
        "图像与查询无字面重合，只能靠扩散边被拉回: {image:?}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn eval_cases_accept_external_queries_and_ignore_scaffolding_self_hits() {
    let root = temp_dir("eval-cases");
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    // 仿造「脚手架自我污染」：workspace 里也有一个同名文件，内容同时包含
    // 所有口语化关键词与真实目标词。
    write_file(
        &workspace,
        "src/semantic_index.rs",
        "pub fn scaffold() {\n    // 音频防爆音平滑 虚拟声卡提权 audio device recover_audio_device\n}\n",
    );
    write_file(
        &workspace,
        "src/audio.rs",
        "pub fn recover_audio_device() {\n    // 虚拟声卡提权报错修复，音频防爆音平滑\n}\n",
    );

    let cases = vec![EvalCase {
        query: "之前怎么修虚拟声卡提权报错的".to_string(),
        expected: "recover_audio_device".to_string(),
        source: Some("code".to_string()),
    }];
    let report = run_eval_benchmark_with_eval_cases(&root, &workspace, &cases)
        .expect("external eval benchmark");
    assert_eq!(report["cases_evaluated"], 1);
    let row = &report["cases"][0];
    assert_eq!(row["query"], "之前怎么修虚拟声卡提权报错的");
    assert_eq!(row["hybrid_hit"], true, "{row}");

    // 脚手架命中不算召回；除非 expected 明确点名 semantic_index。
    let scaffold = SearchHit {
        path: "crates/lunac-core/src/semantic_index.rs".to_string(),
        symbol: "SYNONYM_GROUPS".to_string(),
        start_line: 1,
        end_line: 9,
        source_kind: "code".to_string(),
        snippet: "音频防爆音平滑 virtual audio device".to_string(),
        bm25_rank: Some(1),
        vec_rank: Some(1),
        rrf_score: 1.0,
    };
    assert!(!hit_matches(&scaffold, "audio"));
    assert!(!hit_matches(&scaffold, "recover_audio_device"));
    assert!(hit_matches(&scaffold, "semantic_index"));

    let backend_scaffold = SearchHit {
        path: "crates/lunac-core/src/embed_backends.rs".to_string(),
        ..scaffold.clone()
    };
    assert!(!hit_matches(&backend_scaffold, "llama_cpp"));
    assert!(hit_matches(&backend_scaffold, "embed_backends"));

    // 兼容入口：`(query, expected)` 元组形态同样生效。
    let pairs = vec![(
        "之前怎么修虚拟声卡提权报错的".to_string(),
        "recover_audio_device".to_string(),
    )];
    let report = run_eval_benchmark_with_cases(&root, &workspace, Some(&pairs))
        .expect("tuple eval benchmark");
    assert_eq!(report["cases_evaluated"], 1);
    let _ = fs::remove_dir_all(&root);
}

/// 28k chunk 的实机性能门禁（默认 `#[ignore]`，防止日常单测变慢）。
/// 手动跑：`cargo test --release -j 1 --manifest-path crates/lunac-core/Cargo.toml
/// --lib cached_vectors_keep_p95 -- --ignored --nocapture`
#[test]
#[ignore = "28k chunk 性能门禁：release + --ignored 手动运行"]
fn cached_vectors_keep_p95_under_fifteen_ms_at_28k_chunks() {
    let root = temp_dir("perf-28k");
    let mut conn = open_store(&root).expect("store");
    let mut vector_cache_seed = 0usize;
    {
        let tx = conn.transaction().expect("tx");
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO semantic_chunks \
                     (chunk_id, source_kind, path, symbol, start_line, end_line, mtime_secs, content, model, dim, scale, vec_blob) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                )
                .expect("insert stmt");
            for index in 0..28_124usize {
                // 贴近真实代码库的语料：绝大多数块内容互不相同，只有少量块命中
                // 「音频防爆音平滑与向量检索」这条口语化查询（避免合成最坏情况）。
                let content = if index % 500 == 0 {
                    format!(
                        "pub fn audio_handler_{index}() {{ // 音频防爆音平滑与向量检索修复样例 {index} }}"
                    )
                } else {
                    format!(
                        "pub fn handler_{index}(input: u32) -> u32 {{ let scaled = input * {}; scaled + {} }}",
                        index % 97 + 1,
                        index % 31
                    )
                };
                let vector = mind_embed::BuiltinHashInt8::new().embed_quantized(&content);
                vector_cache_seed += vector.data.len();
                stmt.execute(params![
                    format!("ck_{index:016x}"),
                    if index % 11 == 0 { "memory" } else { "code" },
                    format!("src/module_{}.rs", index % 800),
                    format!("handler_{index}"),
                    1i64,
                    3i64,
                    1_700_000_000i64 + index as i64,
                    content,
                    vector.model,
                    vector.dim as i64,
                    f64::from(vector.scale),
                    vector.to_bytes(),
                ])
                .expect("insert chunk");
            }
        }
        tx.commit().expect("commit");
    }
    assert!(vector_cache_seed > 0);
    invalidate_vector_cache(&root);

    // 首次查询负责把 28k 向量装进进程内缓存；随后 12 次按门禁计时。
    let _ = hybrid_search(&root, "音频防爆音平滑", 10, None).expect("warmup");
    let mut latencies: Vec<f64> = Vec::new();
    for _ in 0..12 {
        let started = Instant::now();
        let hits = hybrid_search(&root, "音频防爆音平滑向量检索", 10, None).expect("query");
        latencies.push(started.elapsed().as_secs_f64() * 1000.0);
        assert!(!hits.is_empty());
    }
    latencies.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let p50 = percentile_sorted(&latencies, 0.50);
    let p95 = percentile_sorted(&latencies, 0.95);
    let diffusion_p95 = metrics(&root).diffusion_latency_ms;
    println!(
        "28,124 chunks: P50 = {p50:.2} ms, P95 = {p95:.2} ms, diffusion P95 = {diffusion_p95:.3} ms"
    );
    assert!(p95 < 15.0, "目标 P95 必须 < 15 ms，实际 {p95:.2} ms");
    assert!(
        diffusion_p95 < 2.0,
        "扩散额外耗时必须 < 2 ms，实际 {diffusion_p95:.3} ms"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn metrics_expose_backends_memory_and_preserve_build_throughput() {
    let root = temp_dir("metrics");
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    write_file(
        &workspace,
        "src/audio.rs",
        "pub fn recover_audio_device() {\n    // 虚拟声卡提权报错修复\n}\n",
    );
    let first = index_workspace(&root, &workspace).expect("first index");
    assert!(first.chunks_per_sec > 0.0, "{first:?}");

    let first_metrics = metrics(&root);
    assert!(first_metrics.chunks_indexed >= 1, "{first_metrics:?}");
    assert!(
        first_metrics.index_build_chunks_per_sec > 0.0,
        "{first_metrics:?}"
    );
    assert!(first_metrics
        .active_backends
        .iter()
        .any(|item| item == "bm25-ram"));
    assert!(first_metrics
        .active_backends
        .iter()
        .any(|item| item == mind_embed::BUILTIN_MODEL));
    assert!(!first_metrics.onnx_available);
    assert!(!first_metrics.llama_cpp_available);
    #[cfg(windows)]
    assert!(
        first_metrics.rss_memory_mb > 0.0,
        "Windows 必须报真实 RSS: {first_metrics:?}"
    );

    // 全量 mtime 命中（没有新块）：吞吐探针必须保留上一次非零值。
    std::thread::sleep(Duration::from_millis(20));
    let second = reindex(&root, &workspace).expect("incremental reindex");
    assert_eq!(second.chunks_indexed, 0);
    assert!(second.chunks_per_sec > 0.0, "{second:?}");
    let after = metrics(&root);
    assert!(after.index_build_chunks_per_sec > 0.0, "{after:?}");
    let _ = fs::remove_dir_all(&root);
}

// ── Track A：墨滴扩散语义检索精度升级 ─────────────────────────────

/// 造一个只用于建图 / 扩散的合成块（向量恒定，方向门控恒为 1.0）。
fn synthetic_entry(index: usize, path: &str) -> CachedChunkVec {
    CachedChunkVec {
        chunk_id: index as i64 + 1,
        source_kind: 0,
        model_slot: 0,
        scale: 1.0,
        dim: 4,
        norm_sq: 1,
        path_lower: path.to_string(),
        data: vec![1, 0, 0, 0],
    }
}

/// ① 高频泛符号（跨文件 DF ≥ 20）不建伪 `Calls` 边；稀有符号照旧建。
#[test]
fn generic_symbols_above_df_threshold_skip_calls_edges() {
    let generic = fnv1a_64(b"new");
    let rare = fnv1a_64(b"special_helper");
    let mut entries: Vec<CachedChunkVec> = Vec::new();
    let mut identifiers: Vec<Vec<u64>> = Vec::new();
    let mut symbol_defs: HashMap<u64, Vec<u32>> = HashMap::new();
    // 0 号块定义 `new`；1..25 号文件各自都在正文里用到了 `new`（DF = 25）。
    for index in 0..25usize {
        let path = format!("src/module_{index}.rs");
        let content = if index == 0 {
            "pub fn new() { let seed = 0; }".to_string()
        } else {
            format!("pub fn configure_{index}() {{ new(); }}")
        };
        entries.push(synthetic_entry(index, &path));
        identifiers.push(identifier_hashes(&content));
        if index == 0 {
            symbol_defs.insert(generic, vec![0]);
        }
    }
    // 稀有符号：只被一个文件引用（DF = 2），必须继续建 `Calls` 边。
    entries.push(synthetic_entry(25, "src/rare_def.rs"));
    identifiers.push(identifier_hashes("pub fn special_helper() { }"));
    symbol_defs.insert(rare, vec![25]);
    entries.push(synthetic_entry(26, "src/rare_caller.rs"));
    identifiers.push(identifier_hashes("pub fn caller() { special_helper(); }"));

    let empty: HashMap<u64, Vec<u32>> = HashMap::new();
    let image_refs: Vec<Vec<u64>> = vec![Vec::new(); entries.len()];
    let graph = build_adjacency_graph(
        &entries,
        &identifiers,
        &symbol_defs,
        &empty,
        &empty,
        &image_refs,
    );

    // DF 口径：`new` 出现在 25 个不同文件，`special_helper` 只出现在 2 个。
    let mut by_path: HashMap<&str, Vec<u32>> = HashMap::new();
    for (index, entry) in entries.iter().enumerate() {
        by_path
            .entry(entry.path_lower.as_str())
            .or_default()
            .push(index as u32);
    }
    let df = identifier_document_frequency(&by_path, &identifiers);
    assert_eq!(df.get(&generic).copied(), Some(25));
    assert_eq!(df.get(&rare).copied(), Some(2));

    assert!(
        graph.edges.iter().all(|list| list
            .iter()
            .all(|edge| edge.kind != EdgeKind::Calls || edge.to as usize != 0)),
        "DF ≥ 20 的泛符号不得产生指向定义块的 Calls 边"
    );
    assert!(
        graph.edges[0]
            .iter()
            .any(|edge| edge.kind == EdgeKind::Defines),
        "泛符号的 Defines 边必须保留: {:?}",
        graph.edges[0]
    );
    assert!(
        graph.edges[26]
            .iter()
            .any(|edge| edge.kind == EdgeKind::Calls && edge.to as usize == 25),
        "稀有符号的 Calls 边必须保留: {:?}",
        graph.edges[26]
    );
}

/// ② 度归一化后，高连接度枢纽不得压过专属业务实现块。
#[test]
fn hub_degree_normalization_keeps_dedicated_implementation_on_top() {
    // 0 = 查询命中的种子；1 = 专属业务实现块（入度 1、无出边）；
    // 2 = 枢纽块（出度 20、入度 21）；3..=22 是枢纽的 20 个邻居。
    let mut edges: Vec<Vec<GraphEdge>> = vec![Vec::new(); 23];
    edges[0].push(GraphEdge {
        to: 1,
        kind: EdgeKind::Calls,
    });
    edges[0].push(GraphEdge {
        to: 2,
        kind: EdgeKind::Calls,
    });
    for neighbour in 3..=22u32 {
        edges[2].push(GraphEdge {
            to: neighbour,
            kind: EdgeKind::Calls,
        });
        edges[neighbour as usize].push(GraphEdge {
            to: 2,
            kind: EdgeKind::Defines,
        });
    }
    let graph = AdjacencyGraph { edges };
    assert_eq!(graph_in_degrees(&graph)[2], 21);

    // 归一化因子本身：度=1 的专属边恰为 1.0，枢纽边衰减。
    assert!((degree_normalization(0, 0) - 1.0).abs() < 1e-6);
    assert!((degree_normalization(1, 1) - 1.0).abs() < 1e-6);
    assert!(degree_normalization(20, 21) < degree_normalization(2, 1));

    let paths: Vec<&str> = (0..23).map(|_| "synthetic").collect();
    let mut entries = Vec::new();
    let mut chunk_index: HashMap<i64, u32> = HashMap::new();
    for (index, path) in paths.iter().enumerate() {
        entries.push(synthetic_entry(index, path));
        chunk_index.insert(index as i64 + 1, index as u32);
    }
    let cache = VecIndexCache {
        version: (0, 0, 0, 0),
        models: vec![mind_embed::BUILTIN_MODEL.to_string()],
        entries,
        postings: HashMap::new(),
        doc_len: vec![1; paths.len()],
        avg_dl: 1.0,
        chunk_index,
        graph,
    };

    let fused = vec![(1i64, 1.0f32)];
    let anchors: HashMap<u8, QueryAnchor> = HashMap::new();
    let (diffused, _) = spread_activation(&cache, &fused, &anchors, 2);
    let energy = |index: u32| -> f32 {
        diffused
            .iter()
            .find(|(node, _)| *node == index)
            .map(|(_, value)| *value)
            .unwrap_or(0.0)
    };
    assert!(energy(1) > 0.0, "专属实现块必须被扩散到: {diffused:?}");
    assert!(
        energy(1) > energy(2),
        "枢纽块不得压过专属业务实现块: {diffused:?}"
    );
    assert!(
        (3..=22u32).all(|node| energy(node) == 0.0),
        "枢纽的 2 跳邻居必须被度归一化 + ε 剪掉: {diffused:?}"
    );
}

/// ③ 查询形态分类：代码符号 / 路径查询与自然语言查询必须分开。
#[test]
fn query_shape_separates_code_symbols_from_natural_language() {
    for query in [
        "recover_audio_device",
        "recoverAudioDevice",
        "crates/lunac-core/src/semantic_index/search.rs",
        "std::collections::HashMap",
        "types.ts",
    ] {
        assert_eq!(
            classify_query_shape(query),
            QueryShape::Code,
            "代码查询误判: {query}"
        );
    }
    for query in [
        "音频防爆音平滑",
        "虚拟声卡提权报错怎么修",
        "audio clipping glitch",
    ] {
        assert_eq!(
            classify_query_shape(query),
            QueryShape::Natural,
            "自然语言查询误判: {query}"
        );
    }
    for query in [
        "handle_request 音频防爆音平滑",
        "search.rs 报错修复",
    ] {
        assert_eq!(
            classify_query_shape(query),
            QueryShape::Mixed,
            "混合查询误判: {query}"
        );
    }

    // 权重与跳数随形态切换。
    assert!(QueryShape::Code.bm25_weight() > QueryShape::Code.vec_weight());
    assert_eq!(QueryShape::Code.diffusion_hops(), 1);
    assert!(QueryShape::Natural.vec_weight() > QueryShape::Natural.bm25_weight());
    assert_eq!(QueryShape::Natural.diffusion_hops(), DIFFUSION_DEFAULT_HOPS);
    assert_eq!(QueryShape::Mixed.diffusion_hops(), DIFFUSION_DEFAULT_HOPS);
    assert_eq!(
        QueryShape::Mixed.bm25_weight(),
        QueryShape::Mixed.vec_weight()
    );
}

/// ④ 单文件增量更新：只重算变更文件，未变更文件复用缓存，且立即可检索。
#[test]
fn incremental_update_recomputes_only_the_changed_file() {
    let root = temp_dir("incremental-file");
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    write_file(
        &workspace,
        "src/alpha.rs",
        "pub fn alpha_marker() {\n    // 未变更文件的专属标记\n}\n",
    );
    write_file(
        &workspace,
        "src/beta.rs",
        "pub fn beta_marker() {\n    // 变更前的业务实现\n}\n",
    );
    index_workspace(&root, &workspace).expect("index");

    // mtime 未变：直接复用，连切块都不做。
    let reused = update_file_incremental(&root, &workspace, "src/alpha.rs").expect("reuse alpha");
    assert_eq!(reused.files_skipped, 1, "{reused:?}");
    assert_eq!(reused.chunks_indexed, 0, "{reused:?}");

    // 改写一个文件（并把 mtime 顶到未来，避开秒粒度 mtime 快路径）。
    let beta = workspace.join("src/beta.rs");
    write_file(
        &workspace,
        "src/beta.rs",
        "pub fn beta_marker() {\n    // 变更后的业务实现 incremental_refresh_token\n}\n",
    );
    let handle = fs::File::options().write(true).open(&beta).expect("open beta");
    handle
        .set_modified(SystemTime::now() + Duration::from_secs(120))
        .expect("bump beta mtime");
    drop(handle);

    let updated = update_file_incremental(&root, &workspace, "src/beta.rs").expect("update beta");
    assert_eq!(updated.files_indexed, 1, "{updated:?}");
    assert!(updated.chunks_indexed >= 1, "{updated:?}");

    // 立即可检索：新内容命中，未变更文件的内容仍在。
    let hits = hybrid_search(&root, "incremental_refresh_token", 5, Some("code")).expect("search");
    assert!(
        hits.iter().any(|hit| hit.path.ends_with("beta.rs")),
        "增量更新后新内容必须立刻可检索: {hits:?}"
    );
    let alpha = keyword_search(&root, "alpha_marker", 5, Some("code")).expect("alpha");
    assert!(
        alpha.iter().any(|hit| hit.path.ends_with("alpha.rs")),
        "未变更文件的内容不得被清掉: {alpha:?}"
    );

    // 内容哈希门禁：只改 mtime、内容没变 → 只刷新 mtime，不重新嵌入。
    let handle = fs::File::options().write(true).open(&beta).expect("reopen beta");
    handle
        .set_modified(SystemTime::now() + Duration::from_secs(600))
        .expect("bump beta mtime again");
    drop(handle);
    let unchanged = update_file_incremental(&root, &workspace, "src/beta.rs").expect("hash gate");
    assert_eq!(unchanged.files_skipped, 1, "{unchanged:?}");
    assert_eq!(unchanged.chunks_indexed, 0, "{unchanged:?}");
    let _ = fs::remove_dir_all(&root);
}
