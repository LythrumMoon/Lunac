// core-agent/src/tools_search.rs
// Batch 9（纯机械拆出，零行为变更）：只读扫描缓存（ScanStamp / scan_cache_*）＋
// Glob ＋ Grep ＋ 目录递归与 glob 过滤器（walk / filter_match）。
//
// 原样从 tools.rs 搬来，逻辑、错误文案、输出格式与缓存语义一字未改；
// 对外可见性由 tools.rs 的 pub(crate) use 原样保底。

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use serde_json::Value;

use crate::tools::{
    effective_cwd, guard_read, guard_read_for_tool, normalize, path_is_within, resolve, str_arg,
    strip_verbatim, Ctx, MAX_ENTRIES, MAX_TEXT_BYTES, SKIP_DIRS,
};
use crate::tools_fetch::{clip_line, MAX_GREP_LINE_CHARS};
use crate::tools_worktree::{filter_match, is_binary, walk};
// ── 只读扫描缓存（§待办 1-17 第 6 条，2026-11-05）──────────────────
//
// 为什么要它：同一份目录在单会话里被重复全量扫描，是「单日 665 次 PowerShell /
// 71M 命中 token」的主要来源。`Grep` / `RepoMap` 是仅有的两个**会把每个文件读进
// 内存**的只读工具 —— 参数相同且文件系统没变时，应当复用上次结果，而不是再读一遍。
//
// 失效判据不是 TTL，而是文件系统事实（mtime + 长度）：
//   · 目录 mtime 变 = 有增 / 删 / 改名 ⇒ 整条缓存作废（新文件不会漏掉）；
//   · 文件 mtime 或长度变 = 内容变了 ⇒ 整条缓存作废。
// 任一不成立就重扫 —— 宁可多扫一次，也不返回过期结果。
//
// 缓存只在**进程内**（会话期间有效）、最多 `SCAN_CACHE_MAX` 条；只存最终文本。
// 命中有日志 `scan-cache hit`，排障时能直接回答「这一轮到底扫没扫盘」。
const SCAN_CACHE_MAX: usize = 8;

pub(crate) struct ScanStamp {
    dirs: Vec<(PathBuf, SystemTime)>,
    files: Vec<(PathBuf, SystemTime, u64)>,
}

impl ScanStamp {
    pub(crate) fn capture(dirs: &[PathBuf], files: &[PathBuf]) -> Self {
        let mut stamp = Self {
            dirs: Vec::with_capacity(dirs.len()),
            files: Vec::with_capacity(files.len()),
        };
        for d in dirs {
            if let Ok(t) = fs::metadata(d).and_then(|m| m.modified()) {
                stamp.dirs.push((d.clone(), t));
            }
        }
        for f in files {
            if let Ok(meta) = fs::metadata(f) {
                if let Ok(t) = meta.modified() {
                    stamp.files.push((f.clone(), t, meta.len()));
                }
            }
        }
        stamp
    }

    fn is_current(&self) -> bool {
        for (d, want) in &self.dirs {
            let got = fs::metadata(d).and_then(|m| m.modified()).ok();
            if got.as_ref() != Some(want) {
                return false;
            }
        }
        for (f, want_t, want_len) in &self.files {
            let Ok(meta) = fs::metadata(f) else { return false };
            let got_t = meta.modified().ok();
            if got_t.as_ref() != Some(want_t) || meta.len() != *want_len {
                return false;
            }
        }
        true
    }
}

struct ScanCacheEntry {
    key: String,
    output: String,
    stamp: ScanStamp,
}

fn scan_cache() -> &'static Mutex<Vec<ScanCacheEntry>> {
    static CACHE: OnceLock<Mutex<Vec<ScanCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

/// 命中返回上次输出；已失效的条目顺手淘汰。
///
/// 2026-11-15：`is_current()` 会对 stamp 里的**每个目录、每个文件**做 `fs::metadata`
/// （大仓库上万次）。原实现全程持锁 ⇒ 4 路并行 `Grep` 实际被串行化。现在先摘出条目、
/// 释放锁，再校验；校验期间若有别的线程放进同 key 的新条目，保留新的那条。
pub(crate) fn scan_cache_get(key: &str) -> Option<String> {
    let entry = {
        let mut cache = scan_cache().lock().ok()?;
        let pos = cache.iter().position(|e| e.key == key)?;
        cache.remove(pos)
    };
    if !entry.stamp.is_current() {
        return None;
    }
    let out = entry.output.clone();
    if let Ok(mut cache) = scan_cache().lock() {
        if cache.iter().any(|e| e.key == key) {
            return Some(out);
        }
        cache.insert(0, entry);
        cache.truncate(SCAN_CACHE_MAX);
    }
    Some(out)
}

pub(crate) fn scan_cache_put(key: String, output: &str, stamp: ScanStamp) {
    let Ok(mut cache) = scan_cache().lock() else {
        return;
    };
    cache.retain(|e| e.key != key);
    cache.insert(
        0,
        ScanCacheEntry {
            key,
            output: output.to_string(),
            stamp,
        },
    );
    cache.truncate(SCAN_CACHE_MAX);
}

// ── Glob ─────────────────────────────────────────────────────────

/// 命中路径的输出形态：分隔符统一成**当前平台的原生分隔符**。
///
/// 模式串必须是 `/`（glob crate 的口径，`\` 在它那儿是转义符），而 `glob` 是按
/// `Path::push` 拼出结果路径的 —— push 会补一个**原生**分隔符，于是 Windows 上会吐出
/// `D:/cc\lunac-master\LICENSE` 这种混合形态。这里一次性换成原生分隔符。
fn native_separators(path: &Path) -> String {
    let raw = path.display().to_string();
    if std::path::MAIN_SEPARATOR == '/' {
        raw
    } else {
        raw.replace('/', std::path::MAIN_SEPARATOR_STR)
    }
}

/// 命中的路径相对搜索根是否穿过了 [`SKIP_DIRS`] 里的高噪声目录。
///
/// **只比较「搜索根之下」的组件**：用户显式把 `path` 指进 `backups` / `node_modules`
/// 时，根目录本身不参与判断 ⇒ 该目录里的文件照常返回（既能查备份，也不会被自己挡住）。
/// 只对 `glob` 生效；`walk` 在**下沉之前**剪枝，两者判据同源。
fn hits_skipped_dir(base: &Path, entry: &Path) -> bool {
    let Ok(rel) = entry.strip_prefix(base) else {
        return false;
    };
    rel.components().any(|c| match c {
        Component::Normal(name) => name
            .to_str()
            .map(|s| SKIP_DIRS.iter().any(|d| s.eq_ignore_ascii_case(d)))
            .unwrap_or(false),
        _ => false,
    })
}

pub(crate) fn glob(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let pattern = str_arg(input, "pattern")?;
    let base = match input.get("path").and_then(Value::as_str) {
        Some(p) if !p.trim().is_empty() => resolve(ctx, p),
        _ => effective_cwd(ctx),
    };
    guard_read_for_tool(ctx, &base)?;

    // 模式以分隔符结尾 ⇒ 调用方要的是**目录**（`*/` = 直接子目录）。glob 的模式本身
    // 不吃结尾的分隔符（`*/` 一条也匹配不到），所以匹配时去掉它、改用 `is_dir()` 过滤；
    // 命中路径因此不带结尾分隔符，与文件条目不会混淆。
    let dirs_only = pattern.ends_with('/') || pattern.ends_with('\\');
    let trimmed = pattern.trim_end_matches(['/', '\\']);
    let body = if dirs_only && !trimmed.is_empty() {
        trimmed
    } else {
        pattern.as_str()
    };

    // CMD-028 P0-7：**边界先判，再扫**。
    //
    // 两条独立的越界形态，必须在把模式交给 `glob::glob_with` 之前拦掉：
    //   ① 绝对模式（`D:\other\**\*.txt`）：原来绝对模式是**原样**交给 glob 的，等于
    //      绕过 `base` 与工作区锁，可以直接列用户整个磁盘；
    //   ② `..` 段（`../../**/*`）：拼进 `base` 后会被 glob 词法展开到 base 之外。
    // 判据：先词法规范化「base + 模式」，起点必须仍在 base 之内。
    if Path::new(&pattern).is_absolute() || body.split(['/', '\\']).any(|s| s == "..") {
        let probe = if Path::new(&pattern).is_absolute() {
            normalize(&strip_verbatim(Path::new(body)))
        } else {
            normalize(&base.join(body))
        };
        if !path_is_within(&probe, &base) {
            return Err(format!(
                "Access denied: pattern {pattern} escapes the search root ({})",
                base.display()
            ));
        }
    }

    // glob crate 以 `/` 为分隔符、`\` 是转义符 —— 必须转成正斜杠
    let joined = if Path::new(&pattern).is_absolute() {
        body.to_string()
    } else {
        format!("{}/{}", base.display(), body)
    }
    .replace('\\', "/");

    let opts = glob::MatchOptions {
        case_sensitive: false,
        require_literal_separator: true,
        require_literal_leading_dot: true,
    };
    // E8：递归模式（`**`）**不能**交给 `glob` 库自己走树 —— 它不知道 `SKIP_DIRS`，
    // 会照样钻进 `backups` / `_attic` / `toolchains` / `node_modules`（实测单次 11.36s），
    // 出口再过滤只能去掉噪声、去不掉耗时。这里改用 `walk`：它在**下沉之前**剪枝，
    // 与 `Grep` 共用同一张忽略表。非递归模式仍走 `glob`（只读一层，不会慢）。
    //
    // 绝对模式刻意保留给 `glob`：它已经显式指定了目标路径，且这里要避免
    // `strip_prefix` 在混合分隔符下误判相对模式。
    let recursive = !Path::new(&pattern).is_absolute()
        && body.split(['/', '\\']).any(|segment| segment == "**");
    // deny 命中数：**要报出来**。静默跳过会让模型误以为「目录里没有文件」，
    // 而实际情况是「有，但不给你看」—— 这两件事对下一步决策完全不同。
    let mut denied = 0usize;
    // `walk` 在**下沉之前**剪掉的整棵禁读子树数（递归分支用；非递归分支恒 0）。
    let mut denied_dirs = 0usize;
    let matched: Box<dyn Iterator<Item = PathBuf>> = if recursive {
        let pat = glob::Pattern::new(&body.replace('\\', "/"))
            .map_err(|e| format!("bad pattern: {e}"))?;
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        walk(
            &base,
            0,
            &mut files,
            &mut dirs,
            &ctx.deny_read_dirs,
            &mut denied_dirs,
        );
        let pool = if dirs_only { dirs } else { files };
        let mut out = Vec::new();
        for entry in pool {
            let rel = entry
                .strip_prefix(&base)
                .unwrap_or(&entry)
                .to_string_lossy()
                .replace('\\', "/");
            if pat.matches_with(&rel, opts) {
                out.push(entry);
            }
        }
        Box::new(out.into_iter())
    } else {
        let entries = glob::glob_with(&joined, opts).map_err(|e| format!("bad pattern: {e}"))?;
        Box::new(entries.flatten())
    };

    let mut hits: Vec<String> = Vec::new();
    // 截断要**说出来**：以前 `break` 掉再排序，模型看到的是「一共就这么点」的假象。
    let mut truncated = false;
    // 高噪声目录命中数：同样要说出来，否则模型会以为整个工作区只有这么点文件。
    let mut skipped = 0usize;
    for entry in matched {
        let matched_kind = if dirs_only {
            entry.is_dir()
        } else {
            entry.is_file()
        };
        if !matched_kind {
            continue;
        }
        // E8：默认根下的 `backups` / `_attic` / `toolchains` / `node_modules` … 一律不列。
        // 显式 `path` 指进其中时，`base` 已经发生变化，相对路径里不再含这一段。
        if hits_skipped_dir(&base, &entry) {
            skipped += 1;
            continue;
        }
        // 每一条命中都过读类闸（P0-7）：`glob` 的遍历由库完成，库不知道我们的 deny /
        // 工作区锁，所以出口这里必须逐条复判 —— 否则 `**/*` 会把禁读目录里的文件名
        // 直接列给模型。
        if guard_read(ctx, &entry).is_err() {
            denied += 1;
            continue;
        }
        if hits.len() >= MAX_ENTRIES {
            truncated = true;
            break;
        }
        hits.push(native_separators(&entry));
    }
    if hits.is_empty() {
        return Ok(if denied == 0 && denied_dirs == 0 && skipped == 0 {
            format!("No files matched {pattern}")
        } else {
            format!(
                "No files matched {pattern}（{denied} 条命中落在禁读目录 / 工作区之外，\
                 {denied_dirs} 个禁读目录已整体跳过，{skipped} 条落在默认忽略的高噪声目录，已跳过）"
            )
        });
    }
    hits.sort();
    if truncated {
        hits.push(format!(
            "... (truncated at {MAX_ENTRIES} entries; narrow the pattern or path)"
        ));
    }
    if denied > 0 || denied_dirs > 0 {
        hits.push(format!(
            "... ({denied} 条命中落在禁读目录 / 工作区之外，{denied_dirs} 个禁读目录已整体跳过)"
        ));
    }
    if skipped > 0 {
        hits.push(format!(
            "... ({skipped} 条命中落在默认忽略的高噪声目录，已跳过；如需搜索请显式指定 path)"
        ));
    }
    Ok(hits.join("\n"))
}

// ── Grep ─────────────────────────────────────────────────────────

pub(crate) fn grep(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let pattern = str_arg(input, "pattern")?;
    let base = match input.get("path").and_then(Value::as_str) {
        Some(p) if !p.trim().is_empty() => resolve(ctx, p),
        _ => effective_cwd(ctx),
    };
    guard_read_for_tool(ctx, &base)?;

    let ignore_case = input
        .get("ignore_case")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let filter = input
        .get("glob")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    let compact = input
        .get("compact")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let files_only = input
        .get("files_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let max_per_file_arg = input
        .get("max_per_file")
        .and_then(Value::as_u64)
        .map(|n| n.max(1) as usize);
    let compact_mode = compact || max_per_file_arg.is_some();
    let max_per_file = max_per_file_arg.or_else(|| compact.then_some(5));

    let re = regex::RegexBuilder::new(&pattern)
        .case_insensitive(ignore_case)
        .build()
        .map_err(|e| format!("bad regex: {e}"))?;

    // CMD-028 P1-28：`--glob` 过滤模式**编译一次**（原来每个文件编译一次）。
    let filter_pat = match filter.as_deref() {
        Some(f) => Some((
            glob::Pattern::new(&f.replace('\\', "/"))
                .map_err(|e| format!("bad glob: {e}"))?,
            f.contains('/') || f.contains('\\'),
        )),
        None => None,
    };

    // 重复扫描复用（§待办 1-17 第 6 条）：key 只由「参数 + 基目录」决定；
    // 是否仍然有效由 `ScanStamp` 用目录 / 文件 mtime 判定（见文件头的注释）。
    let cache_key = format!(
        "grep\u{1f}{pattern}\u{1f}{}\u{1f}{}\u{1f}{ignore_case}\u{1f}compact={compact_mode}\u{1f}files_only={files_only}\u{1f}max={}",
        base.display(),
        filter.as_deref().unwrap_or(""),
        max_per_file.map(|n| n.to_string()).unwrap_or_default()
    );
    if let Some(out) = scan_cache_get(&cache_key) {
        crate::log::info(format!(
            "scan-cache hit: Grep `{pattern}` @ {}（目录与文件 mtime 未变，跳过重扫）",
            base.display()
        ));
        return Ok(out);
    }

    let mut files: Vec<PathBuf> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    if base.is_file() {
        files.push(base.clone());
    } else {
        // CMD-028 P0-7：deny 目录在**下沉之前**剪掉（见 `walk` 的注释）。
        let mut pruned_deny = 0usize;
        walk(
            &base,
            0,
            &mut files,
            &mut dirs,
            &ctx.deny_read_dirs,
            &mut pruned_deny,
        );
    }

    let mut hits: Vec<String> = Vec::new();
    let mut grouped: Vec<(String, Vec<String>, usize)> = Vec::new();
    let mut matched_files: Vec<String> = Vec::new();
    let mut emitted = 0usize;
    // 截断要**说出来**（CMD-028 P1-28）：原来的 `break 'files` 之后什么都不说，
    // 模型会以为「就这么多命中」。凡是封顶的路径，输出里必须有痕迹。
    let mut truncated = false;
    'files: for file in &files {
        if let Some((pat, has_sep)) = &filter_pat {
            if !filter_match(pat, *has_sep, file, &base) {
                continue;
            }
        }
        let Ok(meta) = fs::metadata(file) else { continue };
        if meta.len() > MAX_TEXT_BYTES {
            continue;
        }
        let Ok(bytes) = fs::read(file) else { continue };
        if is_binary(&bytes) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        if files_only {
            for line in text.lines() {
                if re.is_match(line) {
                    if emitted >= MAX_ENTRIES {
                        truncated = true;
                        break 'files;
                    }
                    matched_files.push(file.display().to_string());
                    emitted += 1;
                    break;
                }
            }
            continue;
        }
        if compact_mode {
            let cap = max_per_file.unwrap_or(5);
            let mut lines: Vec<String> = Vec::new();
            let mut total = 0usize;
            let mut outline: Option<Vec<lunac_indexer::code_index::CodeSymbol>> = None;
            for (i, line) in text.lines().enumerate() {
                if re.is_match(line) {
                    total += 1;
                    if lines.len() < cap {
                        let suffix =
                            grep_enclosing_suffix(&mut outline, file, &text, i + 1);
                        lines.push(format!(
                            "{}: {}{}",
                            i + 1,
                            clip_line(line.trim_end(), MAX_GREP_LINE_CHARS),
                            suffix
                        ));
                    }
                }
            }
            if total > 0 {
                let room = MAX_ENTRIES.saturating_sub(emitted);
                if lines.len() > room {
                    lines.truncate(room);
                    truncated = true;
                }
                if !lines.is_empty() {
                    emitted += lines.len();
                    grouped.push((file.display().to_string(), lines, total));
                }
                if emitted >= MAX_ENTRIES {
                    truncated = true;
                    break 'files;
                }
            }
            continue;
        }
        let mut outline: Option<Vec<lunac_indexer::code_index::CodeSymbol>> = None;
        for (i, line) in text.lines().enumerate() {
            if re.is_match(line) {
                if hits.len() >= MAX_ENTRIES {
                    truncated = true;
                    break 'files;
                }
                let suffix = grep_enclosing_suffix(&mut outline, file, &text, i + 1);
                hits.push(format!(
                    "{}:{}:{}{}",
                    file.display(),
                    i + 1,
                    clip_line(line.trim_end(), MAX_GREP_LINE_CHARS),
                    suffix
                ));
            }
        }
    }

    let out = if files_only {
        if matched_files.is_empty() {
            format!("No matches for {pattern}")
        } else {
            let mut s = matched_files.join("\n");
            if truncated {
                s.push_str(&format!(
                    "\n... (truncated at {MAX_ENTRIES} matches; narrow the pattern or add a glob filter)"
                ));
            }
            s
        }
    } else if compact_mode {
        if grouped.is_empty() {
            format!("No matches for {pattern}")
        } else {
            let mut out_lines: Vec<String> = Vec::new();
            for (path, lines, total) in &grouped {
                out_lines.push(format!("{path} ({total} matches):"));
                for line in lines {
                    out_lines.push(format!("  {line}"));
                }
                if *total > lines.len() {
                    out_lines.push(format!(
                        "  ... (+{} more matches in this file)",
                        total - lines.len()
                    ));
                }
            }
            let mut s = out_lines.join("\n");
            if truncated {
                s.push_str(&format!(
                    "\n... (truncated at {MAX_ENTRIES} matches; narrow the pattern or add a glob filter)"
                ));
            }
            s
        }
    } else if hits.is_empty() {
        format!("No matches for {pattern}")
    } else {
        let mut s = hits.join("\n");
        if truncated {
            s.push_str(&format!(
                "\n... (truncated at {MAX_ENTRIES} matches; narrow the pattern or add a glob filter)"
            ));
        }
        s
    };
    scan_cache_put(cache_key, &out, ScanStamp::capture(&dirs, &files));
    Ok(out)
}

/// 命中的行若落在某个代码符号区间内，追加 `[in kind name (Lstart-Lend)]` 标注；
/// 找不到外层符号（顶层空行 / 非源码文本）时返回空串，避免噪声。
fn enclosing_annotation(outline: &[lunac_indexer::code_index::CodeSymbol], line: usize) -> String {
    let best = outline
        .iter()
        .filter(|s| s.start_line <= line && line <= s.end_line)
        .min_by_key(|s| {
            (
                s.end_line.saturating_sub(s.start_line),
                std::cmp::Reverse(s.start_line),
            )
        });
    match best {
        Some(sym) => {
            let name = match &sym.parent {
                Some(parent) if !parent.is_empty() => format!("{parent}::{}", sym.name),
                _ => sym.name.clone(),
            };
            format!(
                "  [in {} {} (L{}-L{})]",
                sym.kind, name, sym.start_line, sym.end_line
            )
        }
        None => String::new(),
    }
}

fn grep_enclosing_suffix(
    outline: &mut Option<Vec<lunac_indexer::code_index::CodeSymbol>>,
    file: &Path,
    text: &str,
    line: usize,
) -> String {
    if outline.is_none() {
        *outline = Some(lunac_indexer::code_index::outline_content(file, text));
    }
    outline
        .as_deref()
        .map(|o| enclosing_annotation(o, line))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grep_v42_compact_mode_caps_per_file_and_files_only_lists_paths() {
        let root = std::env::temp_dir().join(format!("lunac-v42-grep-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let a = root.join("a.txt");
        fs::write(&a, (0..8).map(|i| format!("needle {i}\n")).collect::<String>()).unwrap();
        let b = root.join("b.txt");
        fs::write(&b, "needle b\n").unwrap();
        let ctx = crate::lsp::tests::test_ctx(&root);
        let base = serde_json::json!({"pattern": "needle", "path": root.display().to_string()});
        let legacy = grep(&ctx, &base).unwrap();
        assert!(legacy.contains(":1:needle 0") && legacy.contains(":8:needle 7"), "{legacy}");

        let mut compact_in = base.clone();
        compact_in["compact"] = serde_json::json!(true);
        let compact = grep(&ctx, &compact_in).unwrap();
        assert!(compact.contains("a.txt (8 matches):"), "{compact}");
        assert!(compact.contains("  ... (+3 more matches in this file)"), "{compact}");
        assert!(!compact.contains("needle 5"), "default max_per_file=5 must cap: {compact}");

        let mut capped = base.clone();
        capped["max_per_file"] = serde_json::json!(2);
        let capped_out = grep(&ctx, &capped).unwrap();
        assert!(capped_out.contains("  ... (+6 more matches in this file)"), "{capped_out}");
        assert!(!capped_out.contains("needle 2"), "{capped_out}");

        let mut files_only = base.clone();
        files_only["files_only"] = serde_json::json!(true);
        let only = grep(&ctx, &files_only).unwrap();
        assert!(only.contains("a.txt") && only.contains("b.txt"), "{only}");
        assert!(!only.contains("needle"), "files_only must not include content: {only}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn grep_content_appends_enclosing_symbol_annotation() {
        let root = std::env::temp_dir().join(format!("lunac-s2p0-grep-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let src = root.join("sample.rs");
        fs::write(
            &src,
            "pub fn outer() {\n    let needle = 1;\n}\n\nfn other() {\n    let x = 2;\n}\n",
        )
        .unwrap();
        let plain = root.join("notes.txt");
        fs::write(&plain, "needle in plain text\n").unwrap();
        let ctx = crate::lsp::tests::test_ctx(&root);
        let out = grep(
            &ctx,
            &serde_json::json!({
                "pattern": "needle|let x",
                "path": root.display().to_string()
            }),
        )
        .unwrap();
        assert!(
            out.contains("[in function outer (L1-L3)]"),
            "expected enclosing annotation for outer: {out}"
        );
        assert!(
            out.contains("needle in plain text")
                && !out.contains("notes.txt:1:needle in plain text  [in"),
            "plain text must not get noisy annotation: {out}"
        );
        let _ = fs::remove_dir_all(&root);
    }
}

