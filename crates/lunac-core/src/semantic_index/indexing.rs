//! 建库入口：工作区 code / 图片 / `mind.db` 记忆节点的增量索引与 reindex。

use super::*;

// ── 建库（code + memory）─────────────────────────────────────────────

/// 增量索引工作区：`mtime_secs` 未变的文件直接跳过，单文件改动只重建它自己的块。
pub fn index_workspace(root: &Path, workspace: &Path) -> Result<IndexReport, String> {
    let started = Instant::now();
    let mut conn = open_store(root)?;
    let embedder = HybridEmbedder::from_root(root);
    let files = collect_source_files(workspace);
    let mut report = IndexReport::default();
    for path in files {
        let rel = relative_display(workspace, &path);
        let Ok(meta) = fs::metadata(&path) else {
            report.files_skipped += 1;
            continue;
        };
        let mtime = mtime_secs(&meta);
        if indexed_mtime(&conn, "code", &rel) == Some(mtime) {
            report.files_skipped += 1;
            continue;
        }
        let chunks = match chunk_source_file(&path, &rel) {
            Ok(chunks) => chunks,
            Err(_) => {
                report.files_skipped += 1;
                continue;
            }
        };
        let tx = conn
            .transaction()
            .map_err(|error| format!("开始语义索引事务失败: {error}"))?;
        tx.execute(
            "DELETE FROM semantic_chunks WHERE source_kind = 'code' AND path = ?1",
            params![rel],
        )
        .map_err(|error| format!("清理旧语义分块失败: {error}"))?;
        for chunk in &chunks {
            insert_chunk(&tx, "code", chunk, mtime, &embedder)?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO semantic_files(path, source_kind, mtime_secs) \
             VALUES(?1, 'code', ?2)",
            params![rel, mtime],
        )
        .map_err(|error| format!("更新语义索引进度失败: {error}"))?;
        tx.commit()
            .map_err(|error| format!("提交语义索引事务失败: {error}"))?;
        report.chunks_indexed += chunks.len();
        report.files_indexed += 1;
    }
    index_workspace_images(workspace, &mut conn, &embedder, &mut report);
    let total = count_chunks(&conn)?;
    report.finish(started);
    if report.chunks_indexed == 0 {
        // 全量走增量跳过时不能把吞吐探针清零：保留上一次真实建库速度。
        report.chunks_per_sec = last_build_throughput();
    }
    invalidate_vector_cache(root);
    update_build_metrics(total, report.chunks_per_sec);
    Ok(report)
}

/// 索引工作区内的图像文件：只落轻量元信息 + sidecar 文本，绝不加载多模态大模型。
///
/// 单个图像文件的失败（读不到 / 坏数据）只计为 skip，不中断整库。
pub(super) fn index_workspace_images(
    workspace: &Path,
    conn: &mut Connection,
    embedder: &HybridEmbedder,
    report: &mut IndexReport,
) {
    for path in collect_image_files(workspace) {
        let rel = relative_display(workspace, &path);
        let Ok(meta) = fs::metadata(&path) else {
            report.files_skipped += 1;
            continue;
        };
        let mtime = mtime_secs(&meta);
        if indexed_mtime(conn, SOURCE_KIND_IMAGE, &rel) == Some(mtime) {
            report.files_skipped += 1;
            continue;
        }
        let Some(chunk) = image_chunk(&path, &rel) else {
            report.files_skipped += 1;
            continue;
        };
        let Ok(tx) = conn.transaction() else {
            report.files_skipped += 1;
            continue;
        };
        let cleaned = tx.execute(
            "DELETE FROM semantic_chunks WHERE source_kind = ?1 AND path = ?2",
            params![SOURCE_KIND_IMAGE, rel],
        );
        if cleaned.is_err() {
            report.files_skipped += 1;
            continue;
        }
        if insert_chunk(&tx, SOURCE_KIND_IMAGE, &chunk, mtime, embedder).is_err() {
            report.files_skipped += 1;
            continue;
        }
        let recorded = tx
            .execute(
                "INSERT OR REPLACE INTO semantic_files(path, source_kind, mtime_secs) \
                 VALUES(?1, ?2, ?3)",
                params![rel, SOURCE_KIND_IMAGE, mtime],
            )
            .is_ok()
            && tx.commit().is_ok();
        if !recorded {
            report.files_skipped += 1;
            continue;
        }
        report.chunks_indexed += 1;
        report.files_indexed += 1;
    }
}

/// 把一张图像结构化成一个可检索的 `image` 块（纯本地轻量元信息）。
///
/// 正文 = 相对路径 + 文件名分词 + 扩展名 + 宽高（能从文件头读到的话）+ sidecar
/// 文本（同目录 `<name>.ocr.txt` / `<name>.txt`）。不读像素、不调模型。
pub(super) fn image_chunk(path: &Path, display_path: &str) -> Option<CodeChunk> {
    let size = fs::metadata(path).ok()?.len();
    let file_name = path.file_name()?.to_string_lossy().to_string();
    let stem = path
        .file_stem()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| file_name.clone());
    let ext = path
        .extension()
        .map(|value| value.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let words = split_code_identifier(&stem)
        .into_iter()
        .filter(|word| !word.is_empty())
        .collect::<Vec<String>>()
        .join(" ");

    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("image file: {file_name}"));
    lines.push(format!("path: {display_path}"));
    lines.push(format!("format: {ext}"));
    lines.push(format!("bytes: {size}"));
    if !words.is_empty() {
        lines.push(format!("name words: {words}"));
    }
    if let Some((width, height)) = image_dimensions(path, &ext, size) {
        lines.push(format!("dimensions: {width}x{height}"));
    }
    if let Some(directory) = path.parent() {
        for candidate in [
            format!("{file_name}.ocr.txt"),
            format!("{stem}.ocr.txt"),
            format!("{file_name}.txt"),
            format!("{stem}.txt"),
        ] {
            let sidecar = directory.join(&candidate);
            if !sidecar.is_file() {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&sidecar) {
                let text = text.trim();
                if !text.is_empty() {
                    lines.push(format!("ocr text: {}", clip_chars(text, MAX_IMAGE_SIDECAR_CHARS)));
                    break;
                }
            }
        }
    }
    let content = clip_chars(&lines.join("\n"), MAX_CHUNK_CHARS);
    if content.trim().is_empty() {
        return None;
    }
    Some(CodeChunk {
        path: display_path.to_string(),
        symbol: file_name,
        start_line: 1,
        end_line: 1,
        content,
    })
}

/// 从图像文件头读宽高（PNG / JPEG / BMP / GIF，均为纯字节解析）。
///
/// 读不到（webp / svg / ico 或文件头异常）返回 None：属于正常的降级，不报错。
pub(super) fn image_dimensions(path: &Path, ext: &str, size: u64) -> Option<(u32, u32)> {
    match ext {
        "png" | "bmp" | "gif" | "jpg" | "jpeg" => {}
        _ => return None,
    }
    let limit = size.min(MAX_IMAGE_HEADER_BYTES) as usize;
    let mut bytes = vec![0u8; limit];
    let mut file = fs::File::open(path).ok()?;
    let read = file.read(&mut bytes).ok()?;
    bytes.truncate(read);
    header_dimensions(&bytes)
}

/// 纯字节解析文件头宽高。
pub(super) fn header_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG：8 字节签名 + IHDR，宽高在 16..24。
    if bytes.len() >= 24 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a] {
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if width > 0 && height > 0 {
            return Some((width, height));
        }
    }
    // GIF：`GIF87a` / `GIF89a`，宽高是小端 u16。
    if bytes.len() >= 10 && (bytes[..6] == *b"GIF87a" || bytes[..6] == *b"GIF89a") {
        let width = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        let height = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        if width > 0 && height > 0 {
            return Some((width, height));
        }
    }
    // BMP：`BM`，BITMAPINFOHEADER 的宽高是小端 i32（高可能为负 = 自上而下）。
    if bytes.len() >= 26 && bytes[..2] == *b"BM" {
        let width = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
        let height = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
        let width = width.unsigned_abs();
        let height = height.unsigned_abs();
        if width > 0 && height > 0 {
            return Some((width, height));
        }
    }
    // JPEG：逐段扫描 SOF0/SOF1/SOF2 … 拿宽高。
    if bytes.len() >= 4 && bytes[0] == 0xff && bytes[1] == 0xd8 {
        return jpeg_dimensions(bytes);
    }
    None
}

pub(super) fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut index = 2usize;
    while index + 3 < bytes.len() {
        if bytes[index] != 0xff {
            index += 1;
            continue;
        }
        let marker = bytes[index + 1];
        index += 2;
        // 填充字节（连续的 0xff）或 standalone 标记（无长度字段）。
        if marker == 0xff {
            index -= 1;
            continue;
        }
        if marker == 0xd8 || marker == 0xd9 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        if index + 1 >= bytes.len() {
            return None;
        }
        let length = usize::from(u16::from_be_bytes([bytes[index], bytes[index + 1]]));
        if length < 2 {
            return None;
        }
        let is_sof = matches!(marker, 0xc0 | 0xc1 | 0xc2 | 0xc3 | 0xc5 | 0xc6 | 0xc7 | 0xc9 | 0xca | 0xcb | 0xcd | 0xce | 0xcf);
        if is_sof {
            if index + 6 >= bytes.len() {
                return None;
            }
            let height = u32::from(u16::from_be_bytes([bytes[index + 3], bytes[index + 4]]));
            let width = u32::from(u16::from_be_bytes([bytes[index + 5], bytes[index + 6]]));
            if width > 0 && height > 0 {
                return Some((width, height));
            }
            return None;
        }
        if marker == 0xda {
            // SOS：后面的就是熵编码数据，没有宽高字段了。
            return None;
        }
        index += length;
    }
    None
}

/// 把 `mind.db` 的认知节点（`mind_nodes`）索引成 `source_kind = memory` 的块。
///
/// `mind.db` 不存在 / 没有 `mind_nodes` 表时安静返回空报告（零报错）。
pub fn index_mind_memories(root: &Path) -> Result<IndexReport, String> {
    let started = Instant::now();
    let mut report = IndexReport::default();
    let mind_path = crate::library::db_path(root);
    if !mind_path.is_file() {
        report.finish(started);
        return Ok(report);
    }
    let mind = Connection::open_with_flags(&mind_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| format!("打开认知库失败: {error}"))?;
    let _ = mind.busy_timeout(Duration::from_millis(2_000));
    let has_table: Option<String> = mind
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'mind_nodes'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| format!("检查认知库结构失败: {error}"))?;
    if has_table.is_none() {
        report.finish(started);
        return Ok(report);
    }
    let rows: Vec<(String, String, String, String, i64, i64)> = {
        let mut stmt = mind
            .prepare(
                "SELECT id, kind, title, body, created_ms, last_hit_ms FROM mind_nodes LIMIT ?1",
            )
            .map_err(|error| format!("读取认知节点失败: {error}"))?;
        let mapped = stmt
            .query_map(params![MAX_MEMORY_NODES as i64], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })
            .map_err(|error| format!("读取认知节点失败: {error}"))?;
        mapped
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("读取认知节点失败: {error}"))?
    };
    drop(mind);

    let mut conn = open_store(root)?;
    let embedder = HybridEmbedder::from_root(root);
    for (id, kind, title, body, created_ms, last_hit_ms) in rows {
        let path = format!("mind://{id}");
        let mtime = created_ms.max(last_hit_ms).max(0) / 1000;
        if indexed_mtime(&conn, "memory", &path) == Some(mtime) {
            report.files_skipped += 1;
            continue;
        }
        let content = clip_chars(
            &format!("{}\n{}", title.trim(), body.trim()),
            MAX_CHUNK_CHARS,
        );
        if content.trim().is_empty() {
            continue;
        }
        let symbol = if kind.trim().is_empty() {
            "memory".to_string()
        } else {
            kind
        };
        let chunk = CodeChunk {
            path: path.clone(),
            symbol,
            start_line: 0,
            end_line: 0,
            content,
        };
        let tx = conn
            .transaction()
            .map_err(|error| format!("开始记忆索引事务失败: {error}"))?;
        tx.execute(
            "DELETE FROM semantic_chunks WHERE source_kind = 'memory' AND path = ?1",
            params![path],
        )
        .map_err(|error| format!("清理旧记忆分块失败: {error}"))?;
        insert_chunk(&tx, "memory", &chunk, mtime, &embedder)?;
        tx.execute(
            "INSERT OR REPLACE INTO semantic_files(path, source_kind, mtime_secs) \
             VALUES(?1, 'memory', ?2)",
            params![path, mtime],
        )
        .map_err(|error| format!("更新记忆索引进度失败: {error}"))?;
        tx.commit()
            .map_err(|error| format!("提交记忆索引事务失败: {error}"))?;
        report.chunks_indexed += 1;
        report.files_indexed += 1;
    }
    let total = count_chunks(&conn)?;
    report.finish(started);
    if report.chunks_indexed == 0 {
        report.chunks_per_sec = last_build_throughput();
    }
    invalidate_vector_cache(root);
    update_build_metrics(total, report.chunks_per_sec);
    Ok(report)
}

/// 一次完整重建：工作区代码块 + `mind.db` 记忆块。
pub fn reindex(root: &Path, workspace: &Path) -> Result<IndexReport, String> {
    let started = Instant::now();
    let mut report = index_workspace(root, workspace)?;
    let memories = index_mind_memories(root)?;
    report.files_indexed += memories.files_indexed;
    report.files_skipped += memories.files_skipped;
    report.chunks_indexed += memories.chunks_indexed;
    report.elapsed_ms = started.elapsed().as_millis() as u64;
    let secs = started.elapsed().as_secs_f64();
    report.chunks_per_sec = if report.chunks_indexed > 0 && secs > 0.0 {
        report.chunks_indexed as f64 / secs
    } else {
        // 增量重索引全部命中 mtime 跳过：沿用上一次真实建库吞吐，探针不清零。
        last_build_throughput()
    };
    if let Ok(conn) = open_store(root) {
        if let Ok(total) = count_chunks(&conn) {
            update_build_metrics(total, report.chunks_per_sec);
        }
    }
    invalidate_vector_cache(root);
    Ok(report)
}
