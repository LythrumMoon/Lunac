// core-agent/src/tools_read.rs
// Batch 8（从 `tools.rs` 纯机械拆出，零行为变更）：Read（含会话级重复读缓存与 M9
// 读后乐观锁账本）＋ M2 代码符号工具 CodeOutline / FindSymbol / ReadSymbol。
//
// 下面全部代码逐字来自 `tools.rs`，逻辑 / 错误文案 / 输出格式一字未改；
// `tools.rs` 通过 `pub(crate) use crate::tools_read::*;` 原样再导出。

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::ast_skeleton;

/// Batch V4-2: multi-target `Read(targets[])` cap.
pub(crate) const MAX_READ_TARGETS: usize = 6;
/// S2-P0：大文件无 offset/limit 时自动返回结构大纲的阈值与展示上限。
const OUTLINE_AUTO_MIN_LINES: usize = 600;
const OUTLINE_HEADER_LINES: usize = 40;
const OUTLINE_MAX_SYMBOLS: usize = 120;

use crate::tools::{
    clip_line, current_model_name, current_model_supports_vision, decode_utf16,
    detect_text_encoding, effective_cwd, guard_read, guard_read_for_tool, next_read_cache_seq,
    read_cache_entry_fresh, resolve, str_arg, strict_unread_writes, tool_error_envelope, Ctx,
    FileReadRecord, ReadCacheEntry, ReadCacheKey, TextEncoding, FILE_NOT_READ,
    FILE_STALE_CONFLICT, IMAGE_SENTINEL, MAX_LINE_CHARS, MAX_READ_LINES, MAX_TEXT_BYTES,
    READ_DEFAULT_LINES,
};
// ── Read ─────────────────────────────────────────────────────────

/// Compute the `[start, end)` line window for [`read`].
///
/// `limit` omitted ⇒ [`READ_DEFAULT_LINES`] (800, CMD-084 P1-3); explicit values are
/// clamped to [`MAX_READ_LINES`]. Zero-based `start` is always clamped to the file length.
pub(crate) fn read_window(input: &Value, total_lines: usize) -> (usize, usize) {
    let offset = input
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(READ_DEFAULT_LINES as u64)
        .min(MAX_READ_LINES as u64) as usize;
    let start = (offset - 1).min(total_lines);
    let end = start.saturating_add(limit).min(total_lines);
    (start, end)
}

/// 「扩展名看着就是图片」的那一组（小写比较）。用于 [`read`] 里**魔术字节认不出**时
/// 仍然拒绝按文本读，并指向 `OcrImage` / `ImageMeasure`（CMD-119B）。
///
/// 与 `crate::image_media_type`（可内联给视觉模型的 png / jpeg / gif / webp）刻意**不同源**：
/// 那件回答「能不能贴给视觉模型看」，这件回答「这是不是一张图、Read 注定读不了」。
fn image_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    [
        "png", "jpg", "jpeg", "bmp", "webp", "gif", "tif", "tiff", "ico", "heic",
    ]
    .into_iter()
    .find(|known| *known == ext)
}

/// `Read` 的缓存窗口参数：与 [`read_window`] 使用同一套 offset / limit 归一化，
/// 但对外的键保留「归一化后的入参」而不是「文件实际行数」，这样同一个窗口即使文件
/// 变长也仍能命中缓存（签名会先拦住真正的内容变化）。
fn read_cache_window(input: &Value) -> (usize, usize) {
    let offset = input
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(READ_DEFAULT_LINES as u64)
        .min(MAX_READ_LINES as u64) as usize;
    (offset, limit)
}

/// 文件签名 `(mtime_nanos, len)`。mtime 拿不到时用 0，长度仍能挡住绝大多数变化。
fn file_signature(meta: &fs::Metadata) -> (u128, u64) {
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    (mtime_nanos, meta.len())
}

/// 规范化路径（缓存键用）。`canonicalize` 失败时（文件刚被删 / 权限不足）退回原路径。
pub(crate) fn canonical_cache_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// BE-1 P1-5：给上层（main 的批前去重）用的只读检查 —— 命中就返回与
/// [`read`] 完全相同的未变更短桩，未命中返回 `None`（让真正的 `Read` 执行）。
///
/// 与 `read` 共用同一份 `read_cache`、同一套 `(canonical_path, offset, limit)` 键与
/// `(mtime_nanos, len)` 签名，避免两层去重各写一套判据。
pub fn unchanged_read_stub(ctx: &Ctx, input: &Value) -> Option<String> {
    if input.get("targets").is_some() || input.get("symbol").is_some() {
        return None;
    }
    let raw = input.get("file_path").and_then(Value::as_str)?;
    let path = resolve(ctx, raw);
    let has_window = input.get("offset").is_some() || input.get("limit").is_some();
    if !has_window && ast_skeleton::is_code_path(&path) {
        return None;
    }
    let meta = fs::metadata(&path).ok()?;
    let (offset, limit) = read_cache_window(input);
    let canonical = canonical_cache_path(&path);
    let key = ReadCacheKey {
        path: canonical.clone(),
        offset,
        limit,
    };
    let (mtime_nanos, len) = file_signature(&meta);
    let previous = ctx
        .read_cache
        .lock()
        .ok()
        .and_then(|cache| cache.get(&key).copied())?;
    if previous.mtime_nanos != mtime_nanos || previous.len != len {
        return None;
    }
    // Batch 24·M1#2：太老的条目不再回短桩 —— 那次 Read 的原文可能已被滚动折叠 /
    // 压缩换成指针，此时让真正的 `Read` 重读一次才安全。
    if !read_cache_entry_fresh(ctx, &previous) {
        return None;
    }
    Some(format!(
        "[unchanged since previous Read in this session (path={}, offset={offset}, \
         limit={limit}, {} lines); reuse prior context and proceed to Edit/ApplyPatch]",
        canonical.display(),
        previous.lines
    ))
}

/// 写类成功后让**这个路径**的所有窗口缓存失效（BE-1 P1-5）。
pub(crate) fn invalidate_read_cache(ctx: &Ctx, path: &Path) {
    let canonical = canonical_cache_path(path);
    if let Ok(mut cache) = ctx.read_cache.lock() {
        cache.retain(|key, _| key.path != canonical);
    }
}

/// `ApplyPatch` 一次可能改多个文件，且补丁里的路径是相对 / 混合形态；
/// 成功后直接清空整张表（保守但绝不会让模型拿到旧内容）。
pub(crate) fn clear_read_cache(ctx: &Ctx) {
    if let Ok(mut cache) = ctx.read_cache.lock() {
        cache.clear();
    }
}

/// M9：把一次成功读取写进会话级乐观锁账本。
fn record_file_read(ctx: &Ctx, path: &Path, meta: &fs::Metadata, bytes: &[u8]) {
    let canonical = canonical_cache_path(path);
    let (mtime_ns, size) = file_signature(meta);
    let record = FileReadRecord {
        canonical_path: canonical,
        mtime_ns,
        size,
        sha256: crate::sha256_hex(bytes),
    };
    if let Ok(mut ledger) = ctx.read_ledger.lock() {
        ledger.record(record);
    }
}

/// M9：写成功后刷新账本，避免「刚写完再 Edit」被自己的旧 sha 误判成外部修改。
///
/// **只刷新已有记录**：从没 `Read` 过的文件不会被写操作「补记」成已读 ——
/// 否则「直接写 / 直接 Edit 新建临时文件」的旧用法会凭空获得一条乐观锁记录，
/// 后续外部修改反而被误判。严格未读闸由 [`strict_unread_writes`] 单独负责。
pub(crate) fn refresh_read_ledger(ctx: &Ctx, path: &Path) {
    let canonical = canonical_cache_path(path);
    let known = ctx
        .read_ledger
        .lock()
        .ok()
        .is_some_and(|ledger| ledger.get(&canonical).is_some());
    if !known {
        return;
    }
    match fs::metadata(path).and_then(|meta| fs::read(path).map(|bytes| (meta, bytes))) {
        Ok((meta, bytes)) => record_file_read(ctx, path, &meta, &bytes),
        Err(_) => {
            if let Ok(mut ledger) = ctx.read_ledger.lock() {
                ledger.remove(&canonical);
            }
        }
    }
}

/// M9：构造 `FILE_STALE_CONFLICT` 结构化错误。
fn stale_file_error(
    path: &Path,
    record: &FileReadRecord,
    current_sha: Option<&str>,
    current_size: Option<u64>,
) -> String {
    let current_sha = current_sha.unwrap_or("<file missing or unreadable>");
    let current_size = current_size
        .map(|size| size.to_string())
        .unwrap_or_else(|| "?".to_string());
    tool_error_envelope(
        FILE_STALE_CONFLICT,
        true,
        "The file changed on disk after your last Read (external process or another writer). \
         Call Read / ReadSymbol again to get the current content, then retry the write. The \
         external change was preserved — nothing was overwritten.",
        format!(
            "path={} recorded_sha256={} recorded_mtime_ns={} recorded_size={} \
             current_sha256={} current_size={}",
            path.display(),
            record.sha256,
            record.mtime_ns,
            record.size,
            current_sha,
            current_size
        ),
    )
}

/// M9：写前乐观锁校验。
///
/// · 账本里有该路径 ⇒ 磁盘当前 sha256 必须与最后一次读一致，否则 `FILE_STALE_CONFLICT`；
/// · 账本里没有 ⇒ 默认放行（兼容既有「直接写新建 / 临时文件」）；
///   打开 [`strict_unread_writes`] 后，覆盖既有文件必须先 `Read`。
pub(crate) fn guard_stale_write(ctx: &Ctx, path: &Path) -> Result<(), String> {
    let canonical = canonical_cache_path(path);
    let recorded = ctx
        .read_ledger
        .lock()
        .ok()
        .and_then(|ledger| ledger.get(&canonical).cloned());
    match recorded {
        Some(record) => match fs::read(path) {
            Ok(bytes) => {
                let current_sha = crate::sha256_hex(&bytes);
                if current_sha != record.sha256 {
                    Err(stale_file_error(
                        path,
                        &record,
                        Some(&current_sha),
                        Some(bytes.len() as u64),
                    ))
                } else {
                    Ok(())
                }
            }
            Err(_) => Err(stale_file_error(path, &record, None, None)),
        },
        None => {
            if strict_unread_writes() && path.exists() {
                let size = fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
                return Err(tool_error_envelope(
                    FILE_NOT_READ,
                    true,
                    "This file already exists but has not been Read in this session. Call Read \
                     first, then retry the write (strict unread-file guard is enabled by \
                     LUNAC_STRICT_UNREAD_WRITE=1).",
                    format!("path={} size={size}", path.display()),
                ));
            }
            Ok(())
        }
    }
}

pub(crate) fn read(ctx: &Ctx, input: &Value) -> Result<String, String> {
    if let Some(targets) = input.get("targets") {
        return read_targets(ctx, targets);
    }
    read_one(ctx, input)
}

/// Batch V4-2: execute up to [`MAX_READ_TARGETS`] Read targets concurrently in
/// one LLM round and return clearly delimited per-target sections.
fn read_targets(ctx: &Ctx, targets: &Value) -> Result<String, String> {
    let arr = targets
        .as_array()
        .ok_or_else(|| "`targets` must be an array of { file_path, offset?, limit?, symbol? } objects".to_string())?;
    if arr.is_empty() {
        return Err("`targets` must contain at least 1 target".into());
    }
    if arr.len() > MAX_READ_TARGETS {
        return Err(format!(
            "too many Read targets ({}); at most {MAX_READ_TARGETS} per call",
            arr.len()
        ));
    }
    let mut items: Vec<(String, Value)> = Vec::with_capacity(arr.len());
    for (idx, target) in arr.iter().enumerate() {
        let obj = target.as_object().ok_or_else(|| {
            format!("targets[{idx}] must be an object with `file_path`")
        })?;
        let label = obj
            .get("file_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("targets[{idx}] is missing `file_path`"))?
            .to_string();
        items.push((label, target.clone()));
    }
    let total = items.len();
    let results: Vec<(String, Result<String, String>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = items
            .iter()
            .map(|(label, value)| {
                let label = label.clone();
                scope.spawn(move || {
                    let result = read_one(ctx, value);
                    (label, result)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle.join().unwrap_or_else(|_| {
                    ("<worker panicked>".to_string(), Err("Read worker panicked".into()))
                })
            })
            .collect()
    });
    let mut out = String::new();
    for (idx, (label, result)) in results.into_iter().enumerate() {
        if idx > 0 {
            out.push_str("\n\n");
        }
        out.push_str(&format!(
            "===== Read target {}/{}: {} =====\n",
            idx + 1,
            total,
            label
        ));
        match result {
            Ok(text) => out.push_str(&text),
            Err(err) => out.push_str(&format!("Error: {err}")),
        }
    }
    Ok(out)
}

fn read_symbol_view(
    path: &Path,
    lines: &[&str],
    text: &str,
    symbol: &str,
) -> Result<String, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let Some((start_line, end_line)) = ast_skeleton::find_symbol_range(path, symbol)
    else {
        let available: Vec<String> = ast_skeleton::extract_symbols(text, ext)
            .into_iter()
            .take(12)
            .map(|s| format!("{} (L{}-L{})", s.name, s.start_line, s.end_line))
            .collect();
        let hint = if available.is_empty() {
            "no top-level symbols detected".to_string()
        } else {
            format!("available: {}", available.join(", "))
        };
        return Err(format!(
            "symbol `{symbol}` not found in {}; {hint}",
            path.display()
        ));
    };
    let ctx_lines = ast_skeleton::SYMBOL_CONTEXT_LINES;
    let from = (start_line - 1).saturating_sub(ctx_lines);
    let to = (end_line + ctx_lines).min(lines.len());
    let mut out = format!(
        "# {} — symbol `{symbol}` [L{start_line}-L{end_line}] (context L{}-L{})\n",
        path.display(),
        from + 1,
        to.max(from)
    );
    for (offset, line) in lines[from..to].iter().enumerate() {
        out.push_str(&format!(
            "{}\t{}\n",
            from + offset + 1,
            clip_line(line, MAX_LINE_CHARS)
        ));
    }
    Ok(out)
}

fn skeleton_first_view(path: &Path, text: &str, lines: &[&str]) -> String {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let symbols = ast_skeleton::extract_symbols(text, ext);
    let mut out = format!(
        "# {} — {} lines; skeleton-first (> {} lines)\n",
        path.display(),
        lines.len(),
        ast_skeleton::SKELETON_LINE_THRESHOLD
    );
    if symbols.is_empty() {
        out.push_str("(no top-level symbols detected)\n");
    } else {
        for sym in &symbols {
            out.push_str(&format!(
                "{} {} [L{}-L{}]\n",
                sym.kind, sym.name, sym.start_line, sym.end_line
            ));
        }
    }
    let header = ast_skeleton::SKELETON_HEADER_LINES.min(lines.len());
    out.push_str(&format!("# first {header} lines:\n"));
    for (idx, line) in lines.iter().take(header).enumerate() {
        out.push_str(&format!(
            "{}\t{}\n",
            idx + 1,
            clip_line(line, MAX_LINE_CHARS)
        ));
    }
    out.push_str(&format!(
        "[skeleton-first] Call Read(file_path=\"{}\", symbol=\"<name>\") or \
         Read(file_path=\"{}\", offset=1, limit=400) for a detailed window.\n",
        path.display(),
        path.display()
    ));
    out
}

fn outline_auto_view(
    path: &Path,
    lines: &[&str],
    symbols: &[lunac_indexer::code_index::CodeSymbol],
) -> String {
    let mut out = format!(
        "# {} — {} lines total; outline view (> {} lines, no offset/limit)\n",
        path.display(),
        lines.len(),
        OUTLINE_AUTO_MIN_LINES
    );
    let header = OUTLINE_HEADER_LINES.min(lines.len());
    out.push_str(&format!("# first {header} lines:\n"));
    for (idx, line) in lines.iter().take(header).enumerate() {
        out.push_str(&format!(
            "{}\t{}\n",
            idx + 1,
            clip_line(line, MAX_LINE_CHARS)
        ));
    }
    out.push_str(&format!("# outline ({} symbols):\n", symbols.len()));
    for sym in symbols.iter().take(OUTLINE_MAX_SYMBOLS) {
        out.push_str(&format!(
            "{} {} [L{}-L{}]\n",
            sym.kind, sym.name, sym.start_line, sym.end_line
        ));
    }
    if symbols.len() > OUTLINE_MAX_SYMBOLS {
        out.push_str(&format!(
            "... (+{} more symbols)\n",
            symbols.len() - OUTLINE_MAX_SYMBOLS
        ));
    }
    out.push_str(&format!(
        "请使用 Read(file_path=\"{}\", offset=..., limit=...) 精准读取目标符号区间。\n",
        path.display()
    ));
    out
}

fn read_one(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let path = resolve(ctx, &str_arg(input, "file_path")?);
    guard_read_for_tool(ctx, &path)?;

    let meta = fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_dir() {
        return Err(format!(
            "{} is a directory — use Glob or Grep instead",
            path.display()
        ));
    }
    if meta.len() > MAX_TEXT_BYTES {
        return Err(format!(
            "{} is too large ({} bytes, limit {MAX_TEXT_BYTES}) — read a slice with Cmd instead",
            path.display(),
            meta.len()
        ));
    }

    let symbol_arg = input
        .get("symbol")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let has_window = input.get("offset").is_some() || input.get("limit").is_some();
    let code_path = ast_skeleton::is_code_path(&path);
    let use_cache = symbol_arg.is_none() && !(!has_window && code_path);

    // BE-1 P1-5：同一个 `(canonical_path, offset, limit)` 已经读过、且文件签名没变
    // ⇒ 只回一条短桩。`bypass_read_cache: true` 供确实需要原文的调用显式绕开。
    let (offset, limit) = read_cache_window(input);
    let canonical = canonical_cache_path(&path);
    let key = ReadCacheKey {
        path: canonical.clone(),
        offset,
        limit,
    };
    let (mtime_nanos, len) = file_signature(&meta);
    let bypass = input
        .get("bypass_read_cache")
        .and_then(Value::as_bool)
        == Some(true);
    if use_cache && !bypass {
        let cached = ctx
            .read_cache
            .lock()
            .ok()
            .and_then(|cache| cache.get(&key).copied());
        if let Some(previous) = cached {
            // Batch 24·M1#2：新鲜窗口内的未变更短路；过期条目走下面的真读并刷新。
            if previous.mtime_nanos == mtime_nanos && previous.len == len
                && read_cache_entry_fresh(ctx, &previous)
            {
                return Ok(format!(
                    "[unchanged since previous Read in this session (path={}, offset={offset}, \
                     limit={limit}, {} lines); reuse prior context and proceed to Edit/ApplyPatch]",
                    canonical.display(),
                    previous.lines
                ));
            }
        }
    }

    let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    // M9：记录本次读到的完整文件签名（图片 / 文本都记；后续写类工具据此做乐观锁）。
    record_file_read(ctx, &path, &meta, &bytes);
    // 图片不能按 UTF-8 读 —— PNG/JPEG 会变成一整片乱码（2026-10-05 用户报的问题）。
    // 只贴「哨兵 + 绝对路径」，图片本身由 `main.rs` 的 `tool_result_block` 换成 image 块
    // 交给视觉模型（复用 A8 的魔术字节判定与体积上限，见 `IMAGE_SENTINEL`）。
    if let Some(media) = crate::image_media_type(&bytes) {
        // Batch 2-1：纯文本模型（`deepseek-*` / `o1-mini` / `qwen2.5-coder*` …）会丢掉
        // `tool_result` 里的 `image` block。旧文案的 "look at it directly" 让模型以为自己
        // 已经看见图，于是永远不会去调 `OcrImage`。按模型能力分流，并给出可直接照抄的调用。
        if !current_model_supports_vision() {
            return Ok(format!(
                "[image {media}, {} KB] Current model ({}) does not support native image viewing. \
                 Call ToolGateway(op=\"call\", tool=\"OcrImage\", args={{\"path\": \"{}\"}}) \
                 to extract text from this screenshot.\n",
                bytes.len() / 1024,
                current_model_name(),
                path.display(),
            ));
        }
        return Ok(format!(
            "{IMAGE_SENTINEL}{}\n[image {media}, {} KB] The picture itself is attached to this \
             tool result as an image block — look at it directly; this line is only metadata.\n",
            path.display(),
            bytes.len() / 1024,
        ));
    }
    // 扩展名是图片、但魔术字节不在「可内联给视觉模型」的那一组里（BMP / TIFF / 改名残留）：
    // 继续往下就只剩「把像素按 UTF-8 读」这条回头路，吐出来是一屏乱码。**明确指路**，
    // 别让模型在乱码里猜（CMD-119B：图片一律走 OcrImage / ImageMeasure）。
    if let Some(ext) = image_extension(&path) {
        return Err(format!(
            "{}\n这是图片文件（.{ext}），不能用 Read 按文本读取。请改用 OcrImage 提取图中文字与行坐标，\
             或用 ImageMeasure 测量像素尺寸与布局。",
            path.display()
        ));
    }
    // CMD-028 P1-28：UTF-16 文本（`Set-Content -Encoding Unicode` 的默认产物）按
    // UTF-8 读出来是「每个字符后面跟一个 NUL」的乱码。先认 BOM，再按无 BOM 的
    // UTF-16LE 判一次（判据与 `is_binary` 同源，避免两处口径打架）。
    let text = match detect_text_encoding(&bytes) {
        TextEncoding::Utf16Le => decode_utf16(&bytes, false),
        TextEncoding::Utf16Be => decode_utf16(&bytes, true),
        TextEncoding::Utf8 => String::from_utf8_lossy(&bytes).into_owned(),
    };
    let lines: Vec<&str> = text.lines().collect();

    if let Some(symbol) = symbol_arg {
        return read_symbol_view(&path, &lines, &text, symbol);
    }
    if !has_window && lines.len() > OUTLINE_AUTO_MIN_LINES {
        let outline = lunac_indexer::code_index::outline_content(&path, &text);
        if !outline.is_empty() {
            return Ok(outline_auto_view(&path, &lines, &outline));
        }
    }
    if code_path && !has_window && lines.len() > ast_skeleton::SKELETON_LINE_THRESHOLD {
        return Ok(skeleton_first_view(&path, &text, &lines));
    }

    let (start, end) = read_window(input, lines.len());

    let mut out = String::new();
    for (i, line) in lines[start..end].iter().enumerate() {
        out.push_str(&format!(
            "{}\t{}\n",
            start + i + 1,
            clip_line(line, MAX_LINE_CHARS)
        ));
    }
    if out.is_empty() {
        out = format!("(empty file: {} lines total)", lines.len());
    }
    // 只记录**这次实际返回的行数**：短桩里的 `<lines>` 就是它，重放时不需要再读文件。
    let returned_lines = end.saturating_sub(start);
    if use_cache {
        if let Ok(mut cache) = ctx.read_cache.lock() {
            cache.insert(
                key,
                ReadCacheEntry {
                    mtime_nanos,
                    len,
                    lines: returned_lines,
                    seq: next_read_cache_seq(ctx),
                },
            );
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn read_batch_v42_supports_symbols_targets_and_skeleton_first() {
        let root = std::env::temp_dir().join(format!("lunac-v42-read-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let ctx = crate::lsp::tests::test_ctx(&root);
        let a = root.join("a.rs");
        fs::write(&a, "pub fn alpha() {\n    let x = 1;\n}\n\npub struct Beta {\n    n: i32,\n}\n").unwrap();
        let b = root.join("b.txt");
        fs::write(&b, "one\ntwo\nthree\n").unwrap();

        let single = read(
            &ctx,
            &serde_json::json!({"file_path": a.display().to_string(), "symbol": "alpha"}),
        )
        .unwrap();
        assert!(single.contains("symbol `alpha` [L1-L3]"), "{single}");
        assert!(single.contains("1\tpub fn alpha()"), "{single}");

        let multi = read(
            &ctx,
            &serde_json::json!({"targets": [
                {"file_path": a.display().to_string(), "symbol": "Beta"},
                {"file_path": b.display().to_string(), "offset": 2, "limit": 2}
            ]}),
        )
        .unwrap();
        assert!(multi.contains("Read target 1/2:"), "{multi}");
        assert!(multi.contains("Read target 2/2:"), "{multi}");
        assert!(multi.contains("struct Beta") && multi.contains("2\ttwo"), "{multi}");
        assert!(read(&ctx, &serde_json::json!({"targets": []})).is_err());

        let big = root.join("big.rs");
        let mut body = String::from("pub fn top() {\n    let _ = 1;\n}\n");
        for i in 0..520 {
            body.push_str(&format!("// filler line {i}\n"));
        }
        let big_lines = body.lines().count();
        fs::write(&big, &body).unwrap();
        let skeleton = read(&ctx, &serde_json::json!({"file_path": big.display().to_string()})).unwrap();
        assert!(skeleton.contains("skeleton-first"), "{skeleton}");
        assert!(skeleton.contains("function top [L1-L3]"), "{skeleton}");
        assert!(skeleton.contains("# first 40 lines:"), "{skeleton}");
        assert!(skeleton.contains("Read(file_path=") && skeleton.contains("symbol="), "{skeleton}");
        assert!(!skeleton.contains(&format!("{}\t// filler", big_lines)), "large file body must stay out of skeleton view");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn read_outline_view_for_large_file_without_window_and_raw_with_offset() {
        let root = std::env::temp_dir().join(format!("lunac-s2p0-read-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let ctx = crate::lsp::tests::test_ctx(&root);
        let big = root.join("large.rs");
        let mut body = String::from("pub fn alpha() {\n    let _ = 1;\n}\n");
        for i in 0..640 {
            body.push_str(&format!("// filler line {i}\n"));
        }
        body.push_str("pub fn omega() {\n    let _ = 2;\n}\n");
        let total_lines = body.lines().count();
        assert!(total_lines > 600);
        fs::write(&big, &body).unwrap();

        let outline = read(
            &ctx,
            &serde_json::json!({"file_path": big.display().to_string()}),
        )
        .unwrap();
        assert!(outline.contains(&format!("{total_lines} lines total")), "{outline}");
        assert!(outline.contains("# first 40 lines:"), "{outline}");
        assert!(outline.contains("function alpha [L1-L3]"), "{outline}");
        assert!(outline.contains("function omega [L644-L646]"), "{outline}");
        assert!(outline.contains("请使用 Read(file_path="), "{outline}");
        assert!(
            !outline.contains("640\t// filler line 639"),
            "body past header must not be dumped: {outline}"
        );

        let windowed = read(
            &ctx,
            &serde_json::json!({"file_path": big.display().to_string(), "offset": 640, "limit": 5}),
        )
        .unwrap();
        assert!(windowed.contains("640\t// filler line 639"), "{windowed}");
        assert!(windowed.contains("644\tpub fn omega()"), "{windowed}");

        // 显式传 limit 也必须走原有窗口读取，而不是大纲视图。
        let limited = read(
            &ctx,
            &serde_json::json!({"file_path": big.display().to_string(), "limit": 3}),
        )
        .unwrap();
        assert!(limited.contains("1\tpub fn alpha()"), "{limited}");
        assert!(!limited.contains("symbols):"), "{limited}");
        let _ = fs::remove_dir_all(&root);
    }
}

// ── M2 代码符号工具（2026-12-08）────────────────────────────────────

/// 大纲 / 检索里显示符号时的名字：有外层符号就写 `Parent::name`。
fn symbol_display(symbol: &lunac_indexer::code_index::CodeSymbol) -> String {
    match &symbol.parent {
        Some(parent) if !parent.is_empty() => format!("{parent}::{}", symbol.name),
        _ => symbol.name.clone(),
    }
}

/// `CodeOutline`：单文件符号大纲（`kind name [Lstart-Lend] signature`）。
pub(crate) fn code_outline(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let path = resolve(ctx, &str_arg(input, "path")?);
    guard_read(ctx, &path)?;
    let symbols = lunac_indexer::code_index::outline_file(&path)?;
    if symbols.is_empty() {
        return Ok(format!("(no symbols found in {})", path.display()));
    }
    let mut out = String::new();
    for symbol in &symbols {
        out.push_str(&format!(
            "{} {} [L{}-L{}] {}\n",
            symbol.kind,
            symbol_display(symbol),
            symbol.start_line,
            symbol.end_line,
            symbol.signature
        ));
    }
    Ok(out)
}

/// `FindSymbol`：按名字跨文件检索定义位置，精确 > 前缀 > 子串。
pub(crate) fn find_code_symbol(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let query = str_arg(input, "query")?;
    let scope = input
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| resolve(ctx, raw));
    if let Some(scope) = &scope {
        guard_read(ctx, scope)?;
    }
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let root = effective_cwd(ctx);
    let hits =
        lunac_indexer::code_index::find_symbol(&root, &query, scope.as_deref(), limit)?;
    if hits.is_empty() {
        return Ok(format!(
            "no symbols matched '{query}' in {}",
            scope.as_deref().unwrap_or(&root).display()
        ));
    }
    let mut out = String::new();
    for symbol in &hits {
        out.push_str(&format!(
            "{}:{}-{} {} {} {}\n",
            symbol.file,
            symbol.start_line,
            symbol.end_line,
            symbol.kind,
            symbol_display(symbol),
            symbol.signature
        ));
    }
    Ok(out)
}

/// `ReadSymbol`：按 AST 边界取一个符号的完整源码（带 1-based 行号）。
pub(crate) fn read_code_symbol(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let path = resolve(ctx, &str_arg(input, "path")?);
    guard_read(ctx, &path)?;
    let symbol_name = str_arg(input, "symbol")?;
    let hits = lunac_indexer::code_index::read_symbol(&path, &symbol_name)?;
    // M9：ReadSymbol 同样是「模型看到过这份文件」，写前乐观锁据此校验。
    if let Ok(meta) = fs::metadata(&path) {
        if let Ok(bytes) = fs::read(&path) {
            record_file_read(ctx, &path, &meta, &bytes);
        }
    }
    let mut out = String::new();
    for (symbol, body) in &hits {
        out.push_str(&format!(
            "{} {} [L{}-L{}] {}\n{}\n",
            symbol.kind,
            symbol_display(symbol),
            symbol.start_line,
            symbol.end_line,
            path.display(),
            body.trim_end()
        ));
    }
    Ok(out)
}

