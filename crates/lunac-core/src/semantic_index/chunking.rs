//! AST 感知切片与工作区文件遍历：符号切块、行窗口回退、扩展名过滤。

use super::*;

// ── AST 感知切片 ─────────────────────────────────────────────────────

/// 解析单个文件并按 AST 符号边界切片；不支持的扩展名 / 解析失败时回退行窗口。
///
/// 超过 1 MB、不可读、是目录都返回可读错误（索引循环把它记为 skip，不中断整库）。
pub fn chunk_source_file(path: &Path, display_path: &str) -> Result<Vec<CodeChunk>, String> {
    let meta = fs::metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if meta.is_dir() {
        return Err(format!("{} is a directory", path.display()));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!(
            "{} is larger than {MAX_FILE_BYTES} bytes; semantic indexing is skipped",
            path.display()
        ));
    }
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return Ok(Vec::new());
    }
    if let Ok(symbols) = lunac_indexer::code_index::extract_file_symbols(path) {
        if !symbols.is_empty() {
            return Ok(symbol_chunks(display_path, &lines, &symbols));
        }
    }
    Ok(line_window_chunks(display_path, &lines))
}

pub(super) fn symbol_chunks(
    display_path: &str,
    lines: &[&str],
    symbols: &[lunac_indexer::code_index::CodeSymbol],
) -> Vec<CodeChunk> {
    let mut out: Vec<CodeChunk> = Vec::new();
    let mut seen: HashSet<(usize, usize, String)> = HashSet::new();
    for symbol in symbols {
        if symbol.start_line == 0 || symbol.end_line < symbol.start_line {
            continue;
        }
        let start = symbol.start_line.max(1);
        if start > lines.len() {
            continue;
        }
        let end = symbol.end_line.min(lines.len());
        if end < start {
            continue;
        }
        if !seen.insert((start, end, symbol.name.clone())) {
            continue;
        }
        let span = end - start + 1;
        if span > MAX_CHUNK_LINES {
            let mut window_start = start;
            let mut part = 0usize;
            while window_start <= end && out.len() < MAX_CHUNKS_PER_FILE {
                let window_end = (window_start + CHUNK_WINDOW_LINES - 1).min(end);
                part += 1;
                push_chunk(
                    &mut out,
                    display_path,
                    &format!("{}#{part}", symbol.name),
                    lines,
                    window_start,
                    window_end,
                );
                if window_end >= end {
                    break;
                }
                window_start = window_end.saturating_sub(CHUNK_OVERLAP_LINES) + 1;
            }
        } else {
            push_chunk(&mut out, display_path, &symbol.name, lines, start, end);
        }
        if out.len() >= MAX_CHUNKS_PER_FILE {
            break;
        }
    }
    out
}

pub(super) fn line_window_chunks(display_path: &str, lines: &[&str]) -> Vec<CodeChunk> {
    let mut out: Vec<CodeChunk> = Vec::new();
    if lines.is_empty() {
        return out;
    }
    let step = FALLBACK_WINDOW_LINES
        .saturating_sub(FALLBACK_OVERLAP_LINES)
        .max(1);
    let mut start = 1usize;
    loop {
        let end = (start + FALLBACK_WINDOW_LINES - 1).min(lines.len());
        push_chunk(
            &mut out,
            display_path,
            &format!("lines:{start}-{end}"),
            lines,
            start,
            end,
        );
        if end >= lines.len() || out.len() >= MAX_CHUNKS_PER_FILE {
            break;
        }
        start += step;
    }
    out
}

pub(super) fn push_chunk(
    out: &mut Vec<CodeChunk>,
    display_path: &str,
    symbol: &str,
    lines: &[&str],
    start: usize,
    end: usize,
) {
    let content = clip_chars(&lines_slice(lines, start, end), MAX_CHUNK_CHARS);
    if content.trim().is_empty() {
        return;
    }
    out.push(CodeChunk {
        path: display_path.to_string(),
        symbol: symbol.to_string(),
        start_line: start,
        end_line: end,
        content,
    });
}

pub(super) fn lines_slice(lines: &[&str], start: usize, end: usize) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let start = start.max(1).min(lines.len());
    let end = end.max(start).min(lines.len());
    lines[start - 1..end].join("\n")
}

pub(super) fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect()
}

/// 单遍扫描工作区，跳过重目录 / 隐藏目录 / 符号链接 / 超 1 MB 文件。
pub(super) fn collect_source_files(workspace: &Path) -> Vec<PathBuf> {
    collect_workspace_files(workspace, &is_indexable_extension, MAX_FILE_BYTES)
}

/// 工作区里的图像文件（按 [`IMAGE_EXTS`]）：同样跳过噪声目录 / 隐藏目录 /
/// 符号链接 / 0 字节文件，但体积上限放宽到 [`MAX_IMAGE_BYTES`]（大图只读文件头）。
pub(super) fn collect_image_files(workspace: &Path) -> Vec<PathBuf> {
    collect_workspace_files(workspace, &is_image_extension, MAX_IMAGE_BYTES)
}

pub(super) fn collect_workspace_files(
    workspace: &Path,
    accept: &dyn Fn(&Path) -> bool,
    max_bytes: u64,
) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(workspace.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        if out.len() >= MAX_INDEX_FILES {
            break;
        }
        let Ok(read) = fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<fs::DirEntry> = read.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if out.len() >= MAX_INDEX_FILES {
                break;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if file_type.is_dir() {
                let skip = name.starts_with('.')
                    || SKIP_DIRS
                        .iter()
                        .any(|item| item.eq_ignore_ascii_case(name.as_str()));
                if !skip && depth + 1 <= MAX_SCAN_DEPTH {
                    stack.push((entry.path(), depth + 1));
                }
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.len() == 0 || meta.len() > max_bytes {
                continue;
            }
            if accept(&path) {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

pub(super) fn is_indexable_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            INDEXABLE_EXTS
                .iter()
                .any(|item| item.eq_ignore_ascii_case(ext))
        })
        .unwrap_or(false)
}

pub(super) fn is_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            IMAGE_EXTS
                .iter()
                .any(|item| item.eq_ignore_ascii_case(ext))
        })
        .unwrap_or(false)
}

pub(super) fn relative_display(workspace: &Path, path: &Path) -> String {
    path.strip_prefix(workspace)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

pub(super) fn mtime_secs(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}
