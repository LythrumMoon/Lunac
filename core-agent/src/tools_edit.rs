// core-agent/src/tools_edit.rs
// Batch 8（从 `tools.rs` 纯机械拆出，零行为变更）：写类工具 Write / Edit / NotebookEdit
// 与它们共用的按路径分片互斥锁（`write_lock_for`）。
//
// 下面全部代码逐字来自 `tools.rs`，逻辑 / 错误文案 / 输出格式一字未改；
// `tools.rs` 通过 `pub(crate) use crate::tools_edit::*;` 原样再导出。

use std::fs;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use serde::Serialize;

use serde_json::{json, Value};

use lunac_indexer::code_index::CodeSymbol;

use crate::tools::{r4_guard_write, resolve, str_arg, write_blocked, Ctx};

use crate::tools_read::{guard_stale_write, invalidate_read_cache, refresh_read_ledger};
// ── 写类工具的按路径互斥（2026-11-15）────────────────────────────────
//
// 为什么需要：主循环里写类工具是**串行**的（`parallel_safe` 不含 Write / Edit /
// NotebookEdit），但**并行子代理**（最多 3 个，`SUBAGENT_PARALLELISM`）可以同时写同一个
// 文件 —— 典型丢更新：两个子代理各读一遍、各改一处，后写的把先写的覆盖掉。
// 这里按「规范化小写路径」哈希到 64 个分片锁之一：同文件必串行，不同文件互不影响。
const WRITE_LOCK_SHARDS: usize = 64;

/// 64 个分片锁本体（进程级、只初始化一次）。
///
/// 单拆出来是为了让 `apply_patch` 能按**分片下标**去重再加锁（CMD-100B）：两条不同路径
/// 哈希到同一分片时，按路径去重挡不住「同一线程二次锁同一把 `Mutex`」的自死锁。
pub(crate) fn write_lock_shards() -> &'static Vec<Mutex<()>> {
    static SHARDS: OnceLock<Vec<Mutex<()>>> = OnceLock::new();
    SHARDS.get_or_init(|| (0..WRITE_LOCK_SHARDS).map(|_| Mutex::new(())).collect())
}

/// 路径 → 分片下标（小写化后 FNV-1a）。
///
/// 小写化：Windows 路径大小写不敏感，`C:\A.rs` 与 `c:\a.rs` 必须是同一把锁。
pub(crate) fn write_lock_shard_index(path: &Path) -> usize {
    let key = path.to_string_lossy().to_lowercase();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash as usize) % WRITE_LOCK_SHARDS
}

pub(crate) fn write_lock_for(path: &Path) -> &'static Mutex<()> {
    &write_lock_shards()[write_lock_shard_index(path)]
}

// ── Write ────────────────────────────────────────────────────────

/// 写入前的编码闸（2026-11-05，§待办 1-17 第 5 条）。
///
/// 两个真实故障：
///   · PowerShell 生成的 tweak 带 UTF-8 BOM，TweakXL 在 `1:1` 报 `Expected group name`，
///     整份静默跳过 ⇒ 连续五轮「正常」作废；
///   · `neck-ab.cmd` 是 UTF-8 无 BOM，`cmd.exe` 按系统代码页 936 解码中文注释，
///     `if (...) else (...)` 解析崩溃、`ren` 一次都没执行，窗口一闪而过。
///
/// 规则：任何写入一律去掉开头的 BOM —— **`BOM_EXT` 里的例外保留**；`.cmd` / `.bat` 的正文
/// 必须是纯 ASCII，否则直接拒绝，并告诉模型把逻辑放进 `.mjs` / `.ps1`、`.cmd` 只留一行
/// ASCII 壳。
///
/// CMD-028 P1-28：`.ps1` / `.nsi` 原来被「一律去 BOM」误伤 —— 而且与本项目自己的教训
/// 直接冲突（见 `Cargo.toml` 里 ImageAnnotate 那段注释：2026-10-27 的中文乱码根因正是
/// **PowerShell 5.1 按 GB2312 读无 BOM 的 .ps1**）。NSIS 的 `.nsi` 同样靠 BOM 判 UTF-8。
/// 所以这几个扩展名：**输入的 BOM 原样保留**；不带 BOM 但含非 ASCII 时**补一个 BOM**
/// （否则 Windows PowerShell 5.1 会按 936 解码，脚本里的中文一律变乱码）。
pub(crate) fn normalize_write_content(path: &Path, content: &str) -> Result<String, String> {
    const BOM: char = '\u{feff}';
    let has_bom = content.starts_with(BOM);
    let text = content.strip_prefix(BOM).unwrap_or(content);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    // 需要 UTF-8 BOM 的扩展名（见上）
    let wants_bom = matches!(ext.as_str(), "ps1" | "psm1" | "nsi" | "nsh");
    if matches!(ext.as_str(), "cmd" | "bat") {
        if let Some((i, ch)) = text.char_indices().find(|(_, c)| !c.is_ascii()) {
            return Err(format!(
                "Refusing to write non-ASCII content to {}: cmd.exe decodes .cmd/.bat with the \
                 system code page (936 here), so Chinese text breaks `if (...) else (...)` blocks \
                 and the file silently does nothing. Put the logic in a .mjs or .ps1 file and keep \
                 the .cmd as a one-line ASCII wrapper (first non-ASCII char at byte {i}: {ch:?}).",
                path.display()
            ));
        }
    }
    if wants_bom && (has_bom || !text.is_ascii()) {
        // 原本有 BOM ⇒ 保留；原本没有但含非 ASCII ⇒ 补上（PowerShell 5.1 / NSIS 的判据）。
        return Ok(format!("{BOM}{text}"));
    }
    Ok(text.to_string())
}

/// BE-1 P1-6：`Write` 覆盖大文件时，新正文小到像「误截断」的判据。
///
/// 触发条件（三个同时成立）：旧文件 `> 8192` 字节、新正文 `< 512` 字节、且新正文
/// 不足旧文件的 10%（>90% 的内容凭空消失）。阈值刻意保守：正常的整文件重写几乎不会
/// 从 8KB 缩到几百字节；真要做这种重写可以显式传 `allow_truncate: true`。
pub(crate) fn write_truncates_large_file(old_len: u64, new_len: usize, allow_truncate: bool) -> bool {
    !allow_truncate
        && old_len > 8_192
        && new_len < 512
        && (new_len as u64).saturating_mul(10) < old_len
}

pub(crate) fn write(ctx: &Ctx, input: &Value) -> Result<String, String> {
    if let Some(why) = write_blocked(ctx, "Write") {
        return Err(why);
    }
    let path = resolve(ctx, &str_arg(input, "file_path")?);
    r4_guard_write(ctx, "Write", &path)?;
    // 与并行子代理按文件互斥（见 `write_lock_for`）：整段写盘期间持有，覆盖「建目录 + 写」。
    let _write_guard = write_lock_for(&path).lock().unwrap_or_else(|e| e.into_inner());
    let content = normalize_write_content(&path, &str_arg(input, "content")?)?;
    // M9：覆盖既有文件前先验乐观锁（未读文件默认放行，严格模式可打开）。
    guard_stale_write(ctx, &path)?;

    // BE-1 P1-6：写之前先看磁盘上的旧文件。`Write` 是最常见的误伤入口 —— 模型读了
    // 一个大文件、只想改几行，却把整份重写成几百字节，目录里就只剩一个残片。
    let old_len = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let allow_truncate = input
        .get("allow_truncate")
        .and_then(Value::as_bool)
        == Some(true);
    if write_truncates_large_file(old_len, content.len(), allow_truncate) {
        return Err(format!(
            "Refusing to overwrite {}: the existing file is {old_len} bytes and the new content \
             is only {} bytes (>90% truncation of a file larger than 8192 bytes). This looks like \
             accidental data loss. Use Edit or ApplyPatch to change only the lines that differ, \
             or pass allow_truncate: true if the tiny whole-file rewrite is intentional.",
            path.display(),
            content.len()
        ));
    }

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
    }
    // CMD-028 P1-28：**原子写**（同目录临时文件 + rename）。
    //
    // `fs::write` 是先截断再写：进程在两步之间被打断（用户点停止 / 崩溃 / 断电），
    // 磁盘上留下的是一个**空文件或半截文件** —— 而这正是 `Write` 最常见的用法
    // （覆盖一个正在被 `cargo` / `node` 读的源码）。rename 于同卷是原子的，
    // 读到旧版或新版，不会读到「什么都不剩」。
    write_atomic(&path, content.as_bytes())?;
    // BE-1 P1-5：写成功后，这个路径的所有族窗口缓存都失效（下一次 Read 必须重放全文）。
    invalidate_read_cache(ctx, &path);
    // M9：账本同步到本次写入后的内容，避免下一次 Edit 被旧 sha 误伤。
    refresh_read_ledger(ctx, &path);
    Ok(format!(
        "Wrote {} bytes to {}",
        content.len(),
        path.display()
    ))
}

/// 同目录临时文件 + `rename`（同卷 rename 是原子的）。
///
/// 临时文件名带进程 id + 纳秒：并行子代理写同一个目录时不会互相踩（`write_lock_for`
/// 只保证同一个**目标路径**串行）。
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write as _;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "out".to_string());
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = path.with_file_name(format!(".{file_name}.{}.{stamp}.tmp", std::process::id()));
    let write_tmp = || -> Result<(), String> {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(bytes)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        // 落盘再 rename：否则「rename 成功但内容仍在页缓存」，断电后可能只剩空文件。
        f.sync_all().map_err(|e| format!("{}: {e}", tmp.display()))?;
        Ok(())
    };
    if let Err(e) = write_tmp() {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            // rename 失败（目标被独占打开）⇒ 清掉临时文件，并把原始错误交出去。
            let _ = fs::remove_file(&tmp);
            Err(format!("{}: {e}", path.display()))
        }
    }
}

// ── Edit ─────────────────────────────────────────────────────────

/// `old_string` 没找到时的最近似行：取 `old` 里最长的一行（>= 8 字），在文件里按
/// 空白折叠后匹配。命中就返回 1-based 行号 + 片段，让模型只重读这一小段。
///
/// 一行 >= 8 字都没有时（`fn f() {` 这种短签名片段很常见）退到「最长且 >= 3 字」的
/// 非空行 —— 有提示总比一句干巴巴的 `not found` 强，而 >= 3 字的下限把 `}` / `);`
/// 这类纯符号行挡在外面（它们几乎命中任意一行，等于误导）。
pub(crate) fn nearest_line_hint(text: &str, old: &str) -> Option<(usize, String)> {
    let longest_at_least = |min: usize| {
        old.lines()
            .map(str::trim)
            .filter(|line| line.chars().count() >= min)
            .max_by_key(|line| line.chars().count())
    };
    let needle = longest_at_least(8).or_else(|| longest_at_least(3))?;
    let needle = needle.split_whitespace().collect::<Vec<_>>().join(" ");
    if needle.is_empty() {
        return None;
    }
    for (index, line) in text.lines().enumerate() {
        let candidate = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if candidate.contains(&needle) {
            let snippet: String = line.trim().chars().take(160).collect();
            return Some((index + 1, snippet));
        }
    }
    None
}

// ── S2-P1：多处冲突符号消歧 + 可选 `symbol` 作用域锚定（2026-12-09）──────
//
// 痛点：大文件里 `old_string` 重复（`let mut x = 0;` / `});` / 同名分支 …）时，模型只
// 拿到一句「匹配到 N 处」，接着整文件重读再猜。这里补两件事：
//   1. 多匹配报错逐处列出 **1-based 行号 + 所属符号**（`enclosing_symbol_for_line`），
//      并提示可加长上下文、或传 `symbol` 精准锚定；
//   2. 传了 `symbol` ⇒ 用 `outline_content` 定位该符号的行区间，把查找替换**严格限定**
//      在那一段字节切片内（只替换该区间再拼回全文）；找不到 / 多个同名符号都报错并列出候选。

/// 多匹配报错里最多列几处匹配。
const AMBIGUOUS_MATCH_LIMIT: usize = 8;
/// `symbol` 定位失败时最多列几个候选符号。
const SYMBOL_CANDIDATE_LIMIT: usize = 12;

/// 每一行的起始字节偏移（下标 `i` = 第 `i + 1` 行的起始字节）。
fn line_start_offsets(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (index, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(index + 1);
        }
    }
    starts
}

/// 1-based 闭区间行号 → 全文字节区间 `[start, end)`（整行，含行尾换行符）。
///
/// 行号越界 / 倒序返回 `None`：调用方据此报错，绝不猜一个范围出来。
fn line_byte_range(text: &str, start_line: usize, end_line: usize) -> Option<(usize, usize)> {
    if start_line == 0 || end_line < start_line {
        return None;
    }
    let total_lines = text.lines().count();
    if start_line > total_lines {
        return None;
    }
    let starts = line_start_offsets(text);
    let end_line = end_line.min(total_lines);
    let start = *starts.get(start_line - 1)?;
    let end = if end_line < total_lines {
        *starts.get(end_line)?
    } else {
        text.len()
    };
    (start <= end && end <= text.len()).then_some((start, end))
}

/// 字节偏移 → 1-based 行号。
fn line_of_byte(text: &str, offset: usize) -> usize {
    text.as_bytes()[..offset.min(text.len())]
        .iter()
        .filter(|b| **b == b'\n')
        .count()
        + 1
}

/// 多匹配报错：逐处列出 1-based 行号 + 所属符号（`- L128 [in function parse_header (L110-L165)]`），
/// 最多前 [`AMBIGUOUS_MATCH_LIMIT`] 处；并提示可加长上下文或传 `symbol` 精准锚定。
///
/// `scope_text` = 实际做匹配的文本（全文，或 `symbol` 锚定后的行区间切片）；
/// `line_base` = `scope_text` 首行在**整个文件**里的行号减一（全文时是 0），
/// 这样报出的行号与 `Read` 看到的行号一致，`enclosing_symbol_for_line` 也在全文上取符号。
fn ambiguous_match_error(
    path: &Path,
    full_text: &str,
    scope_text: &str,
    old: &str,
    line_base: usize,
    symbol: Option<&str>,
) -> String {
    let offsets: Vec<usize> = scope_text.match_indices(old).map(|(i, _)| i).collect();
    let count = offsets.len();
    let scope_note = match symbol {
        Some(name) => format!(" inside symbol `{name}`"),
        None => String::new(),
    };
    let mut out = format!(
        "old_string appears {count} times in {}{scope_note} — include more surrounding context \
         (or pass `symbol` to anchor the edit to one symbol's line range, or set replace_all=true \
         to replace every occurrence). Matches:",
        path.display()
    );
    for offset in offsets.iter().take(AMBIGUOUS_MATCH_LIMIT) {
        let line = line_base + line_of_byte(scope_text, *offset);
        match lunac_indexer::code_index::enclosing_symbol_for_line(path, full_text, line) {
            Some(enclosing) => out.push_str(&format!(
                "\n- L{line} [in {} {} (L{}-L{})]",
                enclosing.kind, enclosing.name, enclosing.start_line, enclosing.end_line
            )),
            None => out.push_str(&format!("\n- L{line}")),
        }
    }
    if count > AMBIGUOUS_MATCH_LIMIT {
        out.push_str(&format!(
            "\n- … and {} more match(es)",
            count - AMBIGUOUS_MATCH_LIMIT
        ));
    }
    out
}

/// 候选符号的短描述：`function foo (L10-L20); …`。
fn describe_symbol_candidates(symbols: &[&CodeSymbol]) -> String {
    symbols
        .iter()
        .take(SYMBOL_CANDIDATE_LIMIT)
        .map(|s| format!("{} {} (L{}-L{})", s.kind, s.name, s.start_line, s.end_line))
        .collect::<Vec<_>>()
        .join("; ")
}

/// 在大纲里按名字定位**唯一**符号的 1-based 闭区间行号。
///
/// 精确匹配优先；没有精确命中时退到「名字包含」的模糊匹配（仍要求唯一）。
/// 找不到 ⇒ 报错并列出文件里可选的符号；多个同名 ⇒ 报错并列出候选行号。
fn resolve_symbol_range(path: &Path, content: &str, symbol: &str) -> Result<(usize, usize), String> {
    let symbols = lunac_indexer::code_index::outline_content(path, content);
    if symbols.is_empty() {
        return Err(format!(
            "symbol `{symbol}` not found in {}: no code symbols were recognized in this file \
             (unsupported language, file too large, or no declarations)",
            path.display()
        ));
    }
    let exact: Vec<&CodeSymbol> = symbols.iter().filter(|s| s.name == symbol).collect();
    let pool: Vec<&CodeSymbol> = if exact.is_empty() {
        let lowered = symbol.to_ascii_lowercase();
        symbols
            .iter()
            .filter(|s| s.name.to_ascii_lowercase().contains(&lowered))
            .collect()
    } else {
        exact
    };
    match pool.len() {
        1 => Ok((pool[0].start_line, pool[0].end_line)),
        0 => {
            let all: Vec<&CodeSymbol> = symbols.iter().collect();
            Err(format!(
                "symbol `{symbol}` not found in {} — available symbols: {}",
                path.display(),
                describe_symbol_candidates(&all)
            ))
        }
        n => Err(format!(
            "symbol `{symbol}` is ambiguous in {}: {n} symbols match — {}",
            path.display(),
            describe_symbol_candidates(&pool)
        )),
    }
}

/// 批量 `edits[]` 里的一项。
struct BatchEdit {
    old_string: String,
    new_string: String,
    replace_all: bool,
}

/// 解析 `edits` 数组：缺失 / 空 ⇒ `None`（走原来的单点 `old_string` 路径）。
fn parse_batch_edits(input: &Value) -> Result<Option<Vec<BatchEdit>>, String> {
    let Some(raw) = input.get("edits") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    if input.get("old_string").is_some() || input.get("new_string").is_some() {
        return Err(
            "edits[] cannot be combined with old_string/new_string; pass exactly one form".into(),
        );
    }
    let Some(items) = raw.as_array() else {
        return Err("edits must be an array of { old_string, new_string, replace_all? }".into());
    };
    if items.is_empty() {
        return Ok(None);
    }
    let mut edits = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let old = item
            .get("old_string")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("edits[{index}].old_string is required"))?;
        if old.is_empty() {
            return Err(format!("edits[{index}].old_string must not be empty"));
        }
        let new = item
            .get("new_string")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("edits[{index}].new_string is required"))?;
        let replace_all = item
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        edits.push(BatchEdit {
            old_string: old.to_string(),
            new_string: new.to_string(),
            replace_all,
        });
    }
    Ok(Some(edits))
}

/// 在内存里顺序应用一整批编辑；任意一项未命中 / 不唯一则**整批失败**（调用方零落盘）。
///
/// CRLF 兼容与单点 `Edit` 同一口径：命中 0 次时用 CRLF 形态重试一次，`new` 一并换 CRLF。
fn apply_batch_edits(path: &Path, text: &str, edits: &[BatchEdit]) -> Result<(String, usize), String> {
    let mut current = text.to_string();
    let mut applied = 0usize;
    for (index, edit) in edits.iter().enumerate() {
        let mut old = edit.old_string.clone();
        let mut new = edit.new_string.clone();
        let mut count = current.matches(&old).count();
        if count == 0 && !old.contains("\r\n") && old.contains('\n') && current.contains("\r\n") {
            let old_crlf = old.replace('\n', "\r\n");
            let crlf_count = current.matches(&old_crlf).count();
            if crlf_count > 0 {
                new = new.replace('\n', "\r\n");
                old = old_crlf;
                count = crlf_count;
            }
        }
        if count == 0 {
            let hint = nearest_line_hint(&current, &old)
                .map(|(line, snippet)| format!("; closest line {line}: {snippet}"))
                .unwrap_or_default();
            return Err(format!(
                "edits[{index}]: old_string not found in {}{hint} (no file was written)",
                path.display()
            ));
        }
        if count > 1 && !edit.replace_all {
            return Err(format!(
                "edits[{index}]: {} (no file was written)",
                ambiguous_match_error(path, &current, &current, &old, 0, None)
            ));
        }
        current = if edit.replace_all {
            current.replace(&old, &new)
        } else {
            current.replacen(&old, &new, 1)
        };
        applied += count;
    }
    Ok((current, applied))
}

pub(crate) fn edit(ctx: &Ctx, input: &Value) -> Result<String, String> {
    if let Some(why) = write_blocked(ctx, "Edit") {
        return Err(why);
    }
    let path = resolve(ctx, &str_arg(input, "file_path")?);
    r4_guard_write(ctx, "Edit", &path)?;
    // 读-改-写整段持锁（丢更新的就是这一段），与 `Write` 同一把分片锁。
    let _write_guard = write_lock_for(&path).lock().unwrap_or_else(|e| e.into_inner());
    // M9：磁盘 sha 与本会话最后一次 Read 不一致 ⇒ 拒绝，绝不覆盖外部修改。
    guard_stale_write(ctx, &path)?;

    // S2-P1：可选 `symbol` —— 把查找替换严格限定在该符号的行区间内（大文件重复文本消歧）。
    let symbol = input
        .get("symbol")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // 批量形态：`edits[]` 一次性多点修改（先在内存里全量预检，全部通过才写盘）。
    if let Some(edits) = parse_batch_edits(input)? {
        if let Some(name) = symbol {
            return Err(format!(
                "symbol `{name}` cannot be combined with edits[] — pass `symbol` on a single \
                 old_string/new_string edit, or disambiguate each edits[] entry with more \
                 context (no file was written)"
            ));
        }
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let (updated, applied) = apply_batch_edits(&path, &text, &edits)?;
        let updated = normalize_write_content(&path, &updated)?;
        write_atomic(&path, updated.as_bytes())?;
        invalidate_read_cache(ctx, &path);
        refresh_read_ledger(ctx, &path);
        return Ok(format!(
            "Edited {}: {applied} occurrence(s) across {} edit(s)",
            path.display(),
            edits.len()
        ));
    }

    let old = str_arg(input, "old_string")?;
    if old.is_empty() {
        return Err("old_string must not be empty".into());
    }
    let new = str_arg(input, "new_string")?;
    let replace_all = input
        .get("replace_all")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    // S2-P1：传了 `symbol` ⇒ 先在大纲里定位该符号的行区间，之后所有匹配 / 替换都只在
    // 那一段字节切片里做（`scope` =（符号名, 该区间首行在整个文件里的行号, 起止字节））。
    let scope = match symbol {
        None => None,
        Some(name) => {
            let (start_line, end_line) = resolve_symbol_range(&path, &text, name)?;
            let (start, end) = line_byte_range(&text, start_line, end_line).ok_or_else(|| {
                format!(
                    "symbol `{name}` line range L{start_line}-L{end_line} is out of range for {}",
                    path.display()
                )
            })?;
            Some((name, start_line, start, end))
        }
    };
    // `scope_text` = 实际做匹配的文本；`line_base` = 它的首行在全文中前面有几行。
    let (scope_text, line_base) = match &scope {
        Some((_, start_line, start, end)) => (&text[*start..*end], start_line - 1),
        None => (text.as_str(), 0),
    };
    // `Read` 是拿 `str::lines()` 渲染的（行尾的 `\r` 被吃掉），所以调用方给的多行
    // `old_string` 一律是 LF；而 Windows 上的目标文件常是 CRLF ⇒ 直接匹配 0 次，
    // 报出来的就是「old_string not found」。命中 0 次时用 CRLF 形态重试一次，
    // 且 `new` 一起换成 CRLF —— 否则一次编辑就把目标段落混成混合行尾。
    let mut old = old;
    let mut new = new;
    let mut count = scope_text.matches(&old).count();
    if count == 0 && !old.contains("\r\n") && old.contains('\n') && scope_text.contains("\r\n") {
        let old_crlf = old.replace('\n', "\r\n");
        let crlf_count = scope_text.matches(&old_crlf).count();
        if crlf_count > 0 {
            new = new.replace('\n', "\r\n");
            old = old_crlf;
            count = crlf_count;
        }
    }
    if count == 0 {
        // 2026-11-21 长跑：Edit 失败后模型会整文件重读再猜，140 次工具里最常见的浪费。
        // 这里直接给最近似的一行（行号 + 片段），让它只重读那一小段。
        // 带 `symbol` 时行号要补回全文件基准（`line_base`），才对得上 `Read` 的输出。
        let hint = nearest_line_hint(scope_text, &old)
            .map(|(line, snippet)| format!("; closest line {}: {snippet}", line + line_base))
            .unwrap_or_default();
        let scope_note = match &scope {
            Some((name, start_line, _, _)) => {
                format!(" inside symbol `{name}` (starts at L{start_line})")
            }
            None => String::new(),
        };
        return Err(format!(
            "old_string not found in {}{scope_note}{hint}",
            path.display()
        ));
    }
    if count > 1 && !replace_all {
        return Err(ambiguous_match_error(
            &path,
            &text,
            scope_text,
            &old,
            line_base,
            scope.as_ref().map(|(name, _, _, _)| *name),
        ));
    }

    // 只替换目标区间，再原样拼回全文（`symbol` 区间之外的内容逐字节不动）。
    let replaced = if replace_all {
        scope_text.replace(&old, &new)
    } else {
        scope_text.replacen(&old, &new, 1)
    };
    let updated = match &scope {
        Some((_, _, start, end)) => format!("{}{}{}", &text[..*start], replaced, &text[*end..]),
        None => replaced,
    };
    // 与 Write 同一道编码闸：编辑后的全文也不得带 BOM，`.cmd` / `.bat` 不得含非 ASCII。
    let updated = normalize_write_content(&path, &updated)?;
    fs::write(&path, updated.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    // BE-1 P1-5：编辑成功后让该路径的重复读缓存失效。
    invalidate_read_cache(ctx, &path);
    refresh_read_ledger(ctx, &path);
    Ok(format!(
        "Edited {}: replaced {count} occurrence(s)",
        path.display()
    ))
}

// ── NotebookEdit ─────────────────────────────────────────────────

/// `NotebookEdit` 的三种编辑模式（Claude Code 口径）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum NotebookMode {
    Replace,
    Insert,
    Delete,
}

/// 按 cell 编辑 Jupyter notebook（`.ipynb`）—— **写类**，拦法与 `Edit` 同源。
///
/// **为什么单开一件、不拿 `Edit` 改 `.ipynb`**：notebook 是结构化 JSON
/// （`cells[]` + `metadata` + `nbformat`），字符串替换在转义后的 `source` 数组上极易改错
/// 结构；本工具按 cell 定位、**只动目标 cell**，其余原样保留。
///
/// **结构与风格**：解析成 `serde_json::Value` 改完再序列化。key 顺序天然是字典序 ——
/// 这正是 Jupyter `nbformat` 的落盘口径（`json.dumps(..., indent=1, sort_keys=True)`）；
/// 缩进由 [`detect_indent`] 沿用原文件，末尾换行也照原样保留 ⇒ 未改动的部分逐字节不变。
pub(crate) fn notebook_edit(ctx: &Ctx, input: &Value) -> Result<String, String> {
    if let Some(why) = write_blocked(ctx, "NotebookEdit") {
        return Err(why);
    }
    let path = resolve(ctx, &str_arg(input, "notebook_path")?);
    r4_guard_write(ctx, "NotebookEdit", &path)?;
    // 读-改-写整段持锁（与 `Write` / `Edit` 同一把分片锁）。
    let _write_guard = write_lock_for(&path).lock().unwrap_or_else(|e| e.into_inner());

    let mode = match input.get("edit_mode").and_then(Value::as_str).unwrap_or("replace") {
        "replace" => NotebookMode::Replace,
        "insert" => NotebookMode::Insert,
        "delete" => NotebookMode::Delete,
        other => {
            return Err(format!(
                "edit_mode must be \"replace\", \"insert\" or \"delete\", got \"{other}\""
            ))
        }
    };
    let new_source = input.get("new_source").and_then(Value::as_str).unwrap_or("");
    let cell_type = input.get("cell_type").and_then(Value::as_str);
    if let Some(ct) = cell_type {
        if ct != "code" && ct != "markdown" {
            return Err(format!("cell_type must be \"code\" or \"markdown\", got \"{ct}\""));
        }
    }
    if mode == NotebookMode::Insert && cell_type.is_none() {
        return Err("cell_type is required when edit_mode is \"insert\"".into());
    }
    // replace / insert 必须有正文（空串 = 清空是合法的）；字段整个缺失多半是模型漏带。
    if mode != NotebookMode::Delete && input.get("new_source").is_none() {
        return Err("new_source is required for replace / insert".into());
    }
    let cell_id = input.get("cell_id").and_then(Value::as_str).filter(|s| !s.is_empty());
    let cell_number = match input.get("cell_number").and_then(Value::as_i64) {
        Some(n) if n >= 0 => Some(n as usize),
        Some(n) => return Err(format!("cell_number must be >= 0, got {n}")),
        None => None,
    };

    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let trailing_nl = text.ends_with('\n');
    let indent = detect_indent(&text);
    let mut doc: Value = serde_json::from_str(&text).map_err(|e| {
        format!("{} is not a valid notebook (JSON parse failed): {e}", path.display())
    })?;
    if !doc.is_object() {
        return Err(format!(
            "{} is not a Jupyter notebook (top level is not a JSON object)",
            path.display()
        ));
    }
    // cell 是否带 id（nbformat 4.5+ 要求；老 notebook 没有）—— 插入新 cell 时据此决定要不要
    // 生成 id，免得给老格式塞一个它不认的字段。
    let uses_ids = doc.get("nbformat_minor").and_then(Value::as_u64).is_some_and(|m| m >= 5)
        || doc
            .get("cells")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|c| c.get("id").is_some()));

    let summary = {
        let cells = doc.get_mut("cells").and_then(Value::as_array_mut).ok_or_else(|| {
            format!("{} is not a Jupyter notebook (no \"cells\" array)", path.display())
        })?;
        match mode {
            NotebookMode::Delete => {
                let i = locate_cell(cells, cell_id, cell_number, false, &path)?;
                cells.remove(i);
                format!(
                    "Deleted cell {i} from {} — {} cell(s) remain",
                    path.display(),
                    cells.len()
                )
            }
            NotebookMode::Replace => {
                let i = locate_cell(cells, cell_id, cell_number, false, &path)?;
                {
                    let obj = cells[i].as_object_mut().ok_or_else(|| {
                        format!("cell {i} in {} is not a JSON object", path.display())
                    })?;
                    // 沿用原 cell 的 source 写法（列表 / 字符串）；缺省按 Jupyter 的列表写。
                    let as_list = !matches!(obj.get("source"), Some(Value::String(_)));
                    obj.insert("source".into(), source_value(new_source, as_list));
                    if let Some(ct) = cell_type {
                        obj.insert("cell_type".into(), Value::String(ct.into()));
                    }
                }
                format!(
                    "Replaced the source of cell {i} in {} — {} cell(s) total",
                    path.display(),
                    cells.len()
                )
            }
            NotebookMode::Insert => {
                let i = locate_cell(cells, cell_id, cell_number, true, &path)?;
                let ct = cell_type.unwrap_or("code");
                cells.insert(i, build_notebook_cell(ct, new_source, uses_ids));
                format!(
                    "Inserted a {ct} cell at position {i} in {} — {} cell(s) total",
                    path.display(),
                    cells.len()
                )
            }
        }
    };

    // 序列化：沿用原缩进，末尾换行照原样保留 ⇒ 未改动的行逐字节不变。
    let mut buf = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(indent.as_slice());
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    doc.serialize(&mut ser)
        .map_err(|e| format!("failed to serialize {}: {e}", path.display()))?;
    let mut out = String::from_utf8(buf)
        .map_err(|e| format!("serialized notebook for {} is not valid UTF-8: {e}", path.display()))?;
    if trailing_nl {
        out.push('\n');
    }
    fs::write(&path, out.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    invalidate_read_cache(ctx, &path);
    Ok(summary)
}

/// 解析目标 cell 的下标。`for_insert` 时允许等于 `cells.len()`（追加），且 `cell_id` 的
/// 语义是「插到该 cell **之后**」；replace / delete 则必须是已存在的 cell。
fn locate_cell(
    cells: &[Value],
    cell_id: Option<&str>,
    cell_number: Option<usize>,
    for_insert: bool,
    path: &Path,
) -> Result<usize, String> {
    if let Some(id) = cell_id {
        let pos = cells
            .iter()
            .position(|c| c.get("id").and_then(Value::as_str) == Some(id))
            .ok_or_else(|| format!("cell id \"{id}\" not found in {}", path.display()))?;
        return Ok(if for_insert { pos + 1 } else { pos });
    }
    let n = cells.len();
    match cell_number {
        Some(k) if for_insert && k <= n => Ok(k),
        Some(k) if !for_insert && k < n => Ok(k),
        Some(k) => Err(format!(
            "cell_number {k} is out of range for {} ({n} cell(s))",
            path.display()
        )),
        None if for_insert => Ok(n),
        None => Err(format!(
            "{}: specify cell_id or cell_number to select a cell",
            path.display()
        )),
    }
}

/// 把一段源文本转成 notebook 的 `source` 取值。`as_list` = Jupyter 的规范写法（按行拆成
/// 字符串数组，除最后一段外每段以 `\n` 结尾）；否则写成单个字符串（沿用原 cell 的写法）。
fn source_value(text: &str, as_list: bool) -> Value {
    if as_list {
        Value::Array(
            text.split_inclusive('\n')
                .map(|line| Value::String(line.to_string()))
                .collect(),
        )
    } else {
        Value::String(text.to_string())
    }
}

/// 造一个新的 notebook cell。字段顺序与 Jupyter 一致 —— `serde_json` 的 Map 是字典序，
/// 正好与 `nbformat` 的 `sort_keys=True` 落盘口径相同。
fn build_notebook_cell(cell_type: &str, source: &str, uses_ids: bool) -> Value {
    let mut m = serde_json::Map::new();
    m.insert("cell_type".into(), Value::String(cell_type.to_string()));
    if cell_type == "code" {
        m.insert("execution_count".into(), Value::Null);
    }
    if uses_ids {
        m.insert("id".into(), Value::String(random_cell_id()));
    }
    m.insert("metadata".into(), json!({}));
    if cell_type == "code" {
        m.insert("outputs".into(), json!([]));
    }
    m.insert("source".into(), source_value(source, true));
    Value::Object(m)
}

/// 新 cell 的 `id`（8 字节随机 → 16 位十六进制）。只在 notebook 用 id 时才调用。
/// getrandom 失败退回时间 / pid 熵（与 mcp_oauth 的兜底同款；id 只需唯一、不需密码学强度）。
fn random_cell_id() -> String {
    let mut buf = [0u8; 8];
    if getrandom::getrandom(&mut buf).is_err() {
        let mut seed = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
            ^ (std::process::id() as u64).rotate_left(17);
        for b in buf.iter_mut() {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            *b = (seed >> 33) as u8;
        }
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// 取原文件的缩进风格（第一个缩进行的前导空白）。Jupyter 落盘恒为 1 个空格；这里照抄原文件，
/// 凡是标准的 notebook 都能沿用，避免整文件重排。解析不出（单行 / 非 pretty）时退回 1 空格。
fn detect_indent(text: &str) -> Vec<u8> {
    for line in text.lines().skip(1) {
        if line.trim().is_empty() {
            continue;
        }
        let ws: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        if !ws.is_empty() {
            return ws.into_bytes();
        }
        break; // 顶级键没有缩进 ⇒ 不是 pretty 输出，用默认
    }
    b" ".to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 两个函数里各有一行完全相同的 `let x = 1;` —— 多处匹配的典型夹具。
    /// 行号：1 `fn alpha` / 2 `let x` / 3 `}` / 4 空行 / 5 `fn beta` / 6 `let x` / 7 `}`。
    const SAMPLE: &str = "fn alpha() {\n    let x = 1;\n}\n\nfn beta() {\n    let x = 1;\n}\n";

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("lunac-s2p1-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    /// 多处重复文本 ⇒ 报错逐处给出 1-based 行号 + 所属符号，并提示可用 `symbol` 锚定。
    #[test]
    fn edit_ambiguous_match_error_lists_lines_and_enclosing_symbols() {
        let root = temp_dir("ambiguous");
        let file = root.join("sample.rs");
        fs::write(&file, SAMPLE).unwrap();
        let ctx = crate::lsp::tests::test_ctx(&root);
        let err = edit(
            &ctx,
            &json!({
                "file_path": file.display().to_string(),
                "old_string": "let x = 1;",
                "new_string": "let x = 2;"
            }),
        )
        .unwrap_err();
        assert!(err.contains("appears 2 times"), "{err}");
        assert!(
            err.contains("L2 [in function alpha (L1-L3)]"),
            "第一处要带行号 + 所属符号：{err}"
        );
        assert!(
            err.contains("L6 [in function beta (L5-L7)]"),
            "第二处要带行号 + 所属符号：{err}"
        );
        assert!(err.contains("symbol"), "要提示可传 symbol 锚定：{err}");
        assert_eq!(fs::read_to_string(&file).unwrap(), SAMPLE, "报错路径不得落盘");
        let _ = fs::remove_dir_all(&root);
    }

    /// 传入 `symbol` ⇒ 只替换目标函数里的重复文本，另一个同名片段逐字节不动；
    /// 符号内仍有多处匹配时报错会写明作用域与行号。
    #[test]
    fn edit_symbol_argument_scopes_replacement_to_one_function() {
        let root = temp_dir("symbol-scope");
        let file = root.join("sample.rs");
        fs::write(&file, SAMPLE).unwrap();
        let ctx = crate::lsp::tests::test_ctx(&root);
        let out = edit(
            &ctx,
            &json!({
                "file_path": file.display().to_string(),
                "old_string": "let x = 1;",
                "new_string": "let x = 2;",
                "symbol": "beta"
            }),
        )
        .unwrap();
        assert!(out.contains("replaced 1 occurrence(s)"), "{out}");
        let after = fs::read_to_string(&file).unwrap();
        assert!(after.contains("fn alpha() {\n    let x = 1;"), "alpha 不得被改：{after}");
        assert!(after.contains("fn beta() {\n    let x = 2;"), "beta 要改到：{after}");

        // 目标符号内部就有两处同名文本 ⇒ 仍报多处匹配，但带上符号作用域与全文件行号。
        let dup = root.join("dup.rs");
        fs::write(&dup, "fn gamma() {\n    let y = 1;\n    let y = 1;\n}\n").unwrap();
        let err = edit(
            &ctx,
            &json!({
                "file_path": dup.display().to_string(),
                "old_string": "let y = 1;",
                "new_string": "let y = 2;",
                "symbol": "gamma"
            }),
        )
        .unwrap_err();
        assert!(err.contains("inside symbol `gamma`"), "{err}");
        assert!(err.contains("L2 [in function gamma (L1-L4)]"), "{err}");
        assert!(err.contains("L3 [in function gamma (L1-L4)]"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    /// `symbol` 找不到 / 多个同名符号 ⇒ 清晰报错并列出候选（含行号），且不落盘。
    #[test]
    fn edit_symbol_argument_reports_missing_and_ambiguous_symbols() {
        let root = temp_dir("symbol-lookup");
        let file = root.join("sample.rs");
        fs::write(&file, SAMPLE).unwrap();
        let ctx = crate::lsp::tests::test_ctx(&root);
        let err = edit(
            &ctx,
            &json!({
                "file_path": file.display().to_string(),
                "old_string": "let x = 1;",
                "new_string": "let x = 2;",
                "symbol": "no_such_symbol"
            }),
        )
        .unwrap_err();
        assert!(err.contains("not found"), "{err}");
        assert!(err.contains("function alpha (L1-L3)"), "要列出候选符号：{err}");
        assert!(err.contains("function beta (L5-L7)"), "要列出候选符号：{err}");
        assert_eq!(fs::read_to_string(&file).unwrap(), SAMPLE, "报错路径不得落盘");

        // 两个 impl 里各有一个 `run` 方法 ⇒ 同名符号歧义，列出候选行号。
        let dup = root.join("dup_impl.rs");
        fs::write(
            &dup,
            "impl A {\n    fn run(&self) {\n        let z = 1;\n    }\n}\n\nimpl B {\n    fn run(&self) {\n        let z = 1;\n    }\n}\n",
        )
        .unwrap();
        let err = edit(
            &ctx,
            &json!({
                "file_path": dup.display().to_string(),
                "old_string": "let z = 1;",
                "new_string": "let z = 2;",
                "symbol": "run"
            }),
        )
        .unwrap_err();
        assert!(err.contains("ambiguous"), "{err}");
        assert!(err.contains("method run (L2-L4)"), "{err}");
        assert!(err.contains("method run (L8-L10)"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }
}
