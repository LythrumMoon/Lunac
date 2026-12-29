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
    // S2-P2：源码文件优先按 AST 符号边界切块（`outline_content` 只看路径 + 文本内容，
    // 不落盘）；符号列表为空 ⇒ 无缝回退按行窗口。纯文本 / Markdown / 配置不走这条 ——
    // 通用降级大纲对它们只会给出「分段标题」，拿来切块只会把正文切碎。
    if is_ast_source_path(path) {
        let symbols = lunac_indexer::code_index::outline_content(path, &text);
        if !symbols.is_empty() {
            return Ok(symbol_chunks(display_path, &lines, &symbols));
        }
    }
    Ok(line_window_chunks(display_path, &lines))
}

/// 走「AST 符号边界切块」的源码扩展名：与 indexer `outline_content` 的解析能力对齐
/// （tree-sitter 七语言 + 提取内联脚本的 `.html`/`.htm` + 规则块的 `.css`/`.scss`）。
/// 其余扩展名（`md` / `txt` / `toml` / `yaml` / `json` / `ini` / `cfg` / `xml` …）
/// 一律回退按行窗口。
const AST_SOURCE_EXTS: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "c", "h", "html", "htm", "css",
    "scss",
];

/// 该路径是否属于可做 AST 符号切块的源码文件。
pub(super) fn is_ast_source_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            AST_SOURCE_EXTS
                .iter()
                .any(|item| item.eq_ignore_ascii_case(ext))
        })
        .unwrap_or(false)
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
                let header = symbol_meta_header(&symbol.kind, &symbol.name, window_start, window_end);
                push_chunk_with_header(
                    &mut out,
                    display_path,
                    &format!("{}#{part}", symbol.name),
                    lines,
                    window_start,
                    window_end,
                    Some(&header),
                );
                if window_end >= end {
                    break;
                }
                window_start = window_end.saturating_sub(CHUNK_OVERLAP_LINES) + 1;
            }
        } else {
            let header = symbol_meta_header(&symbol.kind, &symbol.name, start, end);
            push_chunk_with_header(
                &mut out,
                display_path,
                &symbol.name,
                lines,
                start,
                end,
                Some(&header),
            );
        }
        if out.len() >= MAX_CHUNKS_PER_FILE {
            break;
        }
    }
    out
}

/// 符号块的元信息头：`// symbol: <kind> <name> (L<start>-L<end>)`。
///
/// 写进块正文首行，让 BM25 词项与向量 embedding 双向命中「文件 + 符号 + 行区间」；
/// 空 kind 退化为 `symbol`（解析器没给类别时不至于出现空档）。
pub(super) fn symbol_meta_header(kind: &str, name: &str, start: usize, end: usize) -> String {
    let kind = kind.trim();
    let kind = if kind.is_empty() { "symbol" } else { kind };
    format!("// symbol: {kind} {name} (L{start}-L{end})")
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
    push_chunk_with_header(out, display_path, symbol, lines, start, end, None);
}

/// 同 [`push_chunk`]，但可在正文前加一行元信息头（符号块用它，且总长仍 ≤ `MAX_CHUNK_CHARS`）。
pub(super) fn push_chunk_with_header(
    out: &mut Vec<CodeChunk>,
    display_path: &str,
    symbol: &str,
    lines: &[&str],
    start: usize,
    end: usize,
    header: Option<&str>,
) {
    let header = header.map(str::trim).filter(|h| !h.is_empty());
    let reserved = header.map(|h| h.chars().count() + 1).unwrap_or(0);
    let body = clip_chars(
        &lines_slice(lines, start, end),
        MAX_CHUNK_CHARS.saturating_sub(reserved).max(1),
    );
    if body.trim().is_empty() {
        return;
    }
    let content = match header {
        Some(h) => format!("{h}\n{body}"),
        None => body,
    };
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
