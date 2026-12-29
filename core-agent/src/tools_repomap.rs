// core-agent/src/tools_repomap.rs
// Batch 7（从 `tools.rs` 纯机械拆出，零行为变更）：RepoMap（零依赖正则符号表）＋
// 工具输出的内联预算 / 落盘（`apply_budget` / `spill`）＋ 输出目录与 worktree 目录解析。
//
// 下面全部代码逐字来自 `tools.rs`，逻辑 / 错误文案 / 输出格式一字未改；
// `tools.rs` 通过 `pub(crate) use crate::tools_repomap::*;` 原样再导出。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

use crate::tools::{
    effective_cwd, guard_read, in_deny_read_dirs, is_binary, resolve, scan_cache_get,
    scan_cache_put, Ctx, ScanStamp, SKIP_DIRS,
};

/// 单条工具输出的**内联预算**（字符）：超过就把全文落盘、只内联「头 + 尾 + 路径」。
/// 旧实现是硬截断，超出部分对模型永久消失 —— 见 `apply_budget`。
/// Batch 1：从 12_000 放宽到 20_000，减少正常 `PowerShell` / `Grep` 查代码时的误折叠。
pub(crate) const SPILL_THRESHOLD: usize = 20_000;
/// `Read` 单条结果的**内联预算**（字符）：与 CMD-084 的 800 行默认窗口对齐。
/// 读大文件 400–800 行约 2–3 万字符，沿用偏小的预算会很快落盘截断，模型只能再发
/// 一次带 `offset` 的 Read（白烧一轮）。**只有 `Read` 用这个数**，其它工具仍是
/// `SPILL_THRESHOLD`。
/// Batch 1：从 32_000 放宽到 48_000（800 行大文件基本一次读完，不再被迫二次带 offset 读）。
pub(crate) const READ_SPILL_THRESHOLD: usize = 48_000;
/// 预览保留的头部字符数
pub(crate) const INLINE_HEAD_CHARS: usize = 8_000;
/// 预览保留的尾部字符数（构建/报错的结论通常压在末尾，尾部比中部值钱）
pub(crate) const INLINE_TAIL_CHARS: usize = 2_000;
/// U1-A：`Grep` 溢出入盘时「按文件命中分布」表最多列几个文件。
pub(crate) const GREP_FILE_DISTRIBUTION_TOP_N: usize = 15;
/// 落盘输出的保留天数（与落盘日志同口径）
pub(crate) const KEEP_DAYS: u64 = 7;
/// 落盘正文的字节上限 —— **必须低于 Read / Grep 的 `MAX_TEXT_BYTES`(2MB) 文件门槛**，
/// 否则模型拿不回自己落盘的文件（那两个工具遇到超大文件是直接拒绝/跳过）。
pub(crate) const MAX_SPILL_BYTES: usize = 1_500_000;
// ── RepoMap（零依赖正则符号表，2026-10-14）──────────────────────────
//
// 先验证「Repo Map 是否有价值」：用已有依赖（regex）做**纯正则符号表**，不引 tree-sitter /
// 任何新依赖。文档口径（archive/agent-feature-backlog.md 的 Repo Map 段）的最终形态是
// tree-sitter AST + PageRank + token 预算裁剪；本轮只做**零依赖近似**：
//   · 符号抽取 = 正则（误捞已尽量抑制，但做不到零误报 —— 精度边界见 `extract_symbols`）；
//   · 排序 = **引用计数的近似**（统计符号名在语料里的出现次数），**不是 PageRank**；
//   · 按字符预算截断。
//
// 骨架随文件变化而变 ⇒ **绝不能进 system 固定前缀**（否则每轮 cache miss，违反
// forbidden.md §禁用 45 / code-standards.md §规范 6）。所以做成**按需调用的只读工具**：
// 结果进 tool_result（可变层），不参与固定前缀构造。工具定义本身属固定前缀，新增一次会让
// 前缀变一次、之后稳定。
//
// 扫描**必须跳过 `deny_read_dirs`**（安全项）。⚠️ 这是**策略级过滤、不是沙箱**：`Cmd` /
// `PowerShell` 仍能读到这些目录、符号链接也能绕过（词法比较不解析链接）；RepoMap 只保证
// 【不把 deny 目录里的符号名返回给模型】。见 forbidden.md §禁用 1.1。

/// RepoMap 单次扫描的文件数上限（超限早退，防大仓库卡死）。
pub(crate) const REPO_MAP_MAX_FILES: usize = 600;
/// 单次扫描累计读取的字节上限（超限早退，并如实告知结果可能不全）。
pub(crate) const REPO_MAP_MAX_TOTAL_BYTES: usize = 4 * 1024 * 1024;
/// 单文件**读取上限**（超过只读前缀这么多字节 —— **不整文件跳过**：最大的那个文件往往
/// 正是最核心的，直接跳过会丢掉它）。
pub(crate) const REPO_MAP_MAX_FILE_BYTES: u64 = 1024 * 1024;
/// 目录递归深度上限。
pub(crate) const REPO_MAP_MAX_DEPTH: usize = 12;
/// 每个文件最多列出的符号数（按引用计数取前 N）。
pub(crate) const REPO_MAP_MAX_SYMBOLS_PER_FILE: usize = 40;
/// 输出字符预算（约 2750 token）。超预算按文件分从低到高截断。
/// **刻意低于 `tools::SPILL_THRESHOLD`（20000）**：给截断 / 上限提示留出余量，
/// 免得自身再触发外层「落盘 + 头尾预览」（那就等于「没压到预算」）。
pub(crate) const REPO_MAP_MAX_CHARS: usize = 11_000;

/// 语言族位（符号规则按它过滤；一个扩展名映射到一族，0 = 不抽）。
pub(crate) const L_RUST: u8 = 1;
pub(crate) const L_TSJS: u8 = 2;
pub(crate) const L_PY: u8 = 4;
pub(crate) const L_GO: u8 = 8;
pub(crate) const L_JAVA: u8 = 16;
pub(crate) const L_C: u8 = 32;

/// 一条符号抽取规则：`langs` = 语言族位掩码；正则**行首锚定**，捕获组 1 = 符号名。
pub(crate) struct SymbolRule {
    langs: u8,
    re: regex::Regex,
}

/// 全量符号规则表（进程内只编译一次）。规则刻意**行首锚定** —— 这是抑制「从字符串里误捞」
/// 的主要手段（`let s = "fn foo"` 里的 fn 不在行首，不会被抽到）。
pub(crate) fn symbol_rules() -> &'static [SymbolRule] {
    static RULES: OnceLock<Vec<SymbolRule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let raw: &[(&str, u8)] = &[
            // Rust
            (r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)*(?:async\s+|unsafe\s+|const\s+)*fn\s+([A-Za-z_][A-Za-z0-9_]*)", L_RUST),
            (r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)*struct\s+([A-Za-z_][A-Za-z0-9_]*)", L_RUST),
            (r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)*enum\s+([A-Za-z_][A-Za-z0-9_]*)", L_RUST),
            (r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)*trait\s+([A-Za-z_][A-Za-z0-9_]*)", L_RUST),
            (r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)*mod\s+([A-Za-z_][A-Za-z0-9_]*)", L_RUST),
            (r"^\s*impl(?:<[^>]*>)?\s+([A-Za-z_][A-Za-z0-9_:]*)", L_RUST),
            (r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)*type\s+([A-Za-z_][A-Za-z0-9_]*)", L_RUST),
            (r"^\s*macro_rules!\s+([A-Za-z_][A-Za-z0-9_]*)", L_RUST),
            // JS / TS
            (r"^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?function\s+([A-Za-z_$][A-Za-z0-9_$]*)", L_TSJS),
            (r"^\s*(?:export\s+)?(?:default\s+)?(?:abstract\s+)?class\s+([A-Za-z_$][A-Za-z0-9_$]*)", L_TSJS),
            (r"^\s*(?:export\s+)?interface\s+([A-Za-z_$][A-Za-z0-9_$]*)", L_TSJS),
            (r"^\s*(?:export\s+)?type\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*[=<]", L_TSJS),
            (r"^\s*(?:export\s+)?enum\s+([A-Za-z_$][A-Za-z0-9_$]*)", L_TSJS),
            (r"^\s*(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:async\s+)?(?:function\b|\([^)]*\)\s*=>|\()", L_TSJS),
            // Python
            (r"^\s*(?:async\s+)?def\s+([A-Za-z_][A-Za-z0-9_]*)", L_PY),
            (r"^\s*class\s+([A-Za-z_][A-Za-z0-9_]*)", L_PY),
            // Go
            (r"^\s*func\s+(?:\([^)]*\)\s*)?([A-Za-z_][A-Za-z0-9_]*)", L_GO),
            (r"^\s*type\s+([A-Za-z_][A-Za-z0-9_]*)", L_GO),
            // Java / Kotlin / C#
            (r"^\s*(?:(?:public|private|protected|static|final|abstract|sealed|open|data|internal|override|partial)\s+)*(?:class|interface|enum|record|object)\s+([A-Za-z_][A-Za-z0-9_]*)", L_JAVA),
            (r"^\s*(?:(?:public|private|protected|internal|override|open|suspend|inline|operator|infix|tailrec|abstract)\s+)*fun\s+(?:<[^>]*>\s*)?(?:[A-Za-z_][A-Za-z0-9_]*\.)*([A-Za-z_][A-Za-z0-9_]*)", L_JAVA),
            // C / C++
            (r"^\s*(?:typedef\s+)?(?:struct|enum|union|class)\s+([A-Za-z_][A-Za-z0-9_]*)", L_C),
        ];
        raw.iter()
            .filter_map(|(p, l)| regex::Regex::new(p).ok().map(|re| SymbolRule { langs: *l, re }))
            .collect()
    })
}

/// 扩展名 → 语言族位（0 = 不是我们抽取的源文件类型）。
pub(crate) fn lang_bit(ext: &str) -> u8 {
    match ext {
        "rs" => L_RUST,
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "vue" | "svelte" => L_TSJS,
        "py" => L_PY,
        "go" => L_GO,
        "java" | "kt" | "kts" | "cs" | "scala" => L_JAVA,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" => L_C,
        _ => 0,
    }
}

/// 语料分词（引用计数用）：`[A-Za-z_][A-Za-z0-9_]*`。
pub(crate) fn word_regex() -> &'static regex::Regex {
    static WORD: OnceLock<regex::Regex> = OnceLock::new();
    WORD.get_or_init(|| regex::Regex::new(r"[A-Za-z_][A-Za-z0-9_]*").expect("static word regex"))
}

/// 纯函数：从源文件文本抽符号名（按规则表、行首锚定、前向去重）。
///
/// **精度边界（如实说明 —— 正则近似做不到零误报）**：能抑制最常见的两类误捞 ——
/// ① 行首注释（`//` / `/*` / `*` / `#`）整行跳过；② 行中字符串里的声明样式文本
///（规则行首锚定，故 `let s = "fn foo"` 抽不到）。仍存在的边界：**块注释内部独立成行的
/// 声明样式文本**、**多行字符串 / 模板串里的独立行**可能被误捞；反之少数异形声明
///（宏生成的、跨行的）会漏。故输出只能当「导引」，不是契约。
pub(crate) fn extract_symbols(text: &str, ext: &str) -> Vec<String> {
    let bit = lang_bit(ext);
    if bit == 0 {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for line in text.lines() {
        let t = line.trim_start();
        if t.is_empty() {
            continue;
        }
        let first = t.as_bytes()[0];
        if first == b'/' || first == b'*' || first == b'#' {
            continue; // 行首注释整行跳过
        }
        for rule in symbol_rules() {
            if rule.langs & bit == 0 {
                continue;
            }
            if let Some(m) = rule.re.captures(t).and_then(|c| c.get(1)) {
                let raw = m.as_str();
                let name = raw.rsplit("::").next().unwrap_or(raw).to_string();
                if !name.is_empty() && seen.insert(name.clone()) {
                    out.push(name);
                }
            }
        }
    }
    out
}

/// 递归收集源文件：跳过 `SKIP_DIRS`、跳过 `deny_read_dirs` 命中的目录（整棵子树）、
/// 不追符号链接；文件数 / 深度封顶。
pub(crate) fn collect_source_files(
    ctx: &Ctx,
    dir: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
    dirs: &mut Vec<PathBuf>,
) {
    if depth > REPO_MAP_MAX_DEPTH || out.len() >= REPO_MAP_MAX_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    dirs.push(dir.to_path_buf());
    let mut subdirs: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue; // 不追链接：既防目录环，也防拿链接绕过 deny（词法比较不解析链接）
        }
        if ft.is_dir() {
            let name = entry.file_name().to_string_lossy().to_string();
            if SKIP_DIRS.iter().any(|d| name.eq_ignore_ascii_case(d)) {
                continue;
            }
            if in_deny_read_dirs(&ctx.deny_read_dirs, &path).is_some() {
                continue; // deny 目录整棵子树跳过（安全项）
            }
            subdirs.push(path);
        } else if ft.is_file() {
            if in_deny_read_dirs(&ctx.deny_read_dirs, &path).is_some() {
                continue;
            }
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if lang_bit(&ext) != 0 {
                out.push(path);
                if out.len() >= REPO_MAP_MAX_FILES {
                    return;
                }
            }
        }
    }
    subdirs.sort();
    for d in subdirs {
        if out.len() >= REPO_MAP_MAX_FILES {
            return;
        }
        collect_source_files(ctx, &d, depth + 1, out, dirs);
    }
}

/// 渲染用的单文件条目（已在排序阶段定序）。
pub(crate) struct RepoEntry {
    pub(crate) rel: String,
    pub(crate) symbols: Vec<String>,
}

/// 纯函数：把已排序的条目渲染成骨架，按 `budget` 字符截断。
/// 返回 (文本, 实际写入的文件行数) —— 行数 < 条目数即表示被预算截断。
pub(crate) fn render_repo_map(entries: &[RepoEntry], header: &str, budget: usize) -> (String, usize) {
    let mut out = String::from(header);
    out.push('\n');
    let mut shown = 0usize;
    for e in entries {
        let line = format!("{}: {}\n", e.rel, e.symbols.join(", "));
        if out.chars().count() + line.chars().count() > budget {
            break;
        }
        out.push_str(&line);
        shown += 1;
    }
    (out, shown)
}

/// `RepoMap`（2026-10-14，见本段开头注释）：只读扫描工作区，回一张按引用计数排序、
/// 按预算裁剪的「文件 → 顶层符号」骨架。
pub(crate) fn repo_map(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let base = match input.get("path").and_then(Value::as_str) {
        Some(p) if !p.trim().is_empty() => resolve(ctx, p),
        _ => effective_cwd(ctx),
    };
    guard_read(ctx, &base)?;
    if !base.is_dir() {
        return Err(format!("{} is not a directory", base.display()));
    }

    let started = Instant::now();
    // 重复扫描复用（§待办 1-17 第 6 条）：与 Grep 同一套 mtime 判据。
    // deny 列表也进 key —— 它影响扫描范围（不同作用域不能共用一个结果）。
    let cache_key = format!(
        "repomap\u{1f}{}\u{1f}{:?}",
        base.display(),
        ctx.deny_read_dirs
    );
    if let Some(out) = scan_cache_get(&cache_key) {
        crate::log::info(format!(
            "scan-cache hit: RepoMap @ {}（目录与文件 mtime 未变，跳过重扫）",
            base.display()
        ));
        return Ok(out);
    }

    let mut files: Vec<PathBuf> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    collect_source_files(ctx, &base, 0, &mut files, &mut dirs);
    files.sort();

    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut entries: Vec<RepoEntry> = Vec::new();
    let mut total_bytes = 0usize;
    let mut cap_hit = false;
    for file in &files {
        let Ok(meta) = fs::metadata(file) else { continue };
        let read_cap = REPO_MAP_MAX_FILE_BYTES.min(meta.len()) as usize;
        if total_bytes + read_cap > REPO_MAP_MAX_TOTAL_BYTES {
            cap_hit = true;
            break;
        }
        let Ok(f) = fs::File::open(file) else { continue };
        // 只读前缀：文件可能极大（生成的 / 压缩的），一次性读全会把内存吃光
        let mut bytes = Vec::new();
        if f.take(REPO_MAP_MAX_FILE_BYTES).read_to_end(&mut bytes).is_err() {
            continue;
        }
        if is_binary(&bytes) {
            continue;
        }
        if (meta.len() as usize) > bytes.len() {
            cap_hit = true; // 单文件超上限 ⇒ 只抽了它的前缀
        }
        total_bytes += bytes.len();
        let text = String::from_utf8_lossy(&bytes);
        let ext = file
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let syms = extract_symbols(&text, &ext);
        if syms.is_empty() {
            continue;
        }
        for m in word_regex().find_iter(&text) {
            match counts.get_mut(m.as_str()) {
                Some(n) => *n += 1,
                None => {
                    counts.insert(m.as_str().to_string(), 1);
                }
            }
        }
        let rel = file
            .strip_prefix(&base)
            .unwrap_or(file.as_path())
            .to_string_lossy()
            .replace('\\', "/");
        entries.push(RepoEntry { rel, symbols: syms });
    }

    // 符号按引用计数降序（并列按字典序，保证确定性）；文件分 = 其符号计数之和。
    let mut scored: Vec<(usize, RepoEntry)> = entries
        .into_iter()
        .map(|e| {
            let mut with_score: Vec<(usize, String)> = e
                .symbols
                .into_iter()
                .map(|s| (counts.get(&s).copied().unwrap_or(0), s))
                .collect();
            with_score.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            with_score.truncate(REPO_MAP_MAX_SYMBOLS_PER_FILE);
            let file_score: usize = with_score.iter().map(|(n, _)| *n).sum();
            let symbols: Vec<String> = with_score.into_iter().map(|(_, s)| s).collect();
            (file_score, RepoEntry { rel: e.rel, symbols })
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.rel.cmp(&b.1.rel)));

    let file_count = scored.len();
    let sym_total: usize = scored.iter().map(|(_, e)| e.symbols.len()).sum();
    crate::log::info(format!(
        "RepoMap：扫描 {} 个源文件（{} KB）{}，{} 个符号，用时 {} ms",
        file_count,
        total_bytes / 1024,
        if cap_hit { "（命中体积上限，结果可能不全）" } else { "" },
        sym_total,
        started.elapsed().as_millis()
    ));

    if file_count == 0 {
        let out = format!(
            "[repo-map] No recognized source files under {} (looked for common source \
             extensions; skipped .git / node_modules / target and read-blocked directories).",
            base.display()
        );
        scan_cache_put(cache_key, &out, ScanStamp::capture(&dirs, &files));
        return Ok(out);
    }

    let entries: Vec<RepoEntry> = scored.into_iter().map(|(_, e)| e).collect();
    let header = format!(
        "[repo-map] {} source files, {} symbols ({} KB read); ranked by identifier reference \
         count (approximate, NOT PageRank), most-referenced first, trimmed to a {} char budget.",
        file_count,
        sym_total,
        total_bytes / 1024,
        REPO_MAP_MAX_CHARS
    );
    let (mut body, shown) = render_repo_map(&entries, &header, REPO_MAP_MAX_CHARS);
    if shown < entries.len() {
        body.push_str(&format!(
            "[... map truncated at the {} char budget — {} of {} files shown; narrow the base \
             path or use Grep for a specific symbol.]\n",
            REPO_MAP_MAX_CHARS,
            shown,
            entries.len()
        ));
    }
    if cap_hit {
        body.push_str(
            "[... scan stopped at a size cap (max 600 files / 1 MB per file / 4 MB total); \
             the map may be incomplete.]\n",
        );
    }
    scan_cache_put(cache_key, &body, ScanStamp::capture(&dirs, &files));
    Ok(body)
}

// ── S2-P2：微型 RepoMap（≤ 800 token，动态上下文按需注入）────────────────────

/// 微型 RepoMap 的默认 token 上限（≈ 2,400 字符）。
#[allow(dead_code)]
pub const MICRO_REPO_MAP_MAX_TOKENS: usize = 800;
/// token → 字符的保守换算（1 token ≈ 3 字符）。
#[allow(dead_code)]
pub const MICRO_REPO_MAP_CHARS_PER_TOKEN: usize = 3;
/// 扫描预算：文件数 / 递归深度 / 每文件代表符号数 / 单文件只读前缀。
#[allow(dead_code)]
const MICRO_REPO_MAP_MAX_FILES: usize = 200;
#[allow(dead_code)]
const MICRO_REPO_MAP_MAX_DEPTH: usize = 4;
#[allow(dead_code)]
const MICRO_REPO_MAP_MAX_SYMBOLS_PER_FILE: usize = 6;
#[allow(dead_code)]
const MICRO_REPO_MAP_READ_PREFIX: u64 = 32 * 1024;

/// 微型 RepoMap：给**动态上下文**（可变层 / tail reminder）按需注入的一张
/// 「顶层模块 → 关键源文件 → 代表性导出符号」小地图。
///
/// 与 `RepoMap` 工具的分工：不扫全仓、不做引用计数（那是重活），只扫顶层源码目录、
/// 按「浅层优先」挑文件，**严格截断到 `max_tokens`（× 3 字符）以内**；空目录 /
/// 没有可识别源文件时返回 `None`（调用方据此干脆不注入，不占预算）。
/// 输出只进可变层，**绝不进冻结的系统提示词前缀**（Prompt Cache ≥ 97% 铁律）。
#[allow(dead_code)]
pub fn build_micro_repo_map(root: &Path, max_tokens: usize) -> Option<String> {
    if max_tokens == 0 || !root.is_dir() {
        return None;
    }
    let budget_chars = max_tokens.saturating_mul(MICRO_REPO_MAP_CHARS_PER_TOKEN);
    let mut files: Vec<(usize, PathBuf)> = Vec::new();
    micro_collect_files(root, 0, &mut files);
    if files.is_empty() {
        return None;
    }
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let header = format!(
        "[micro-repo-map] {} source file(s): top modules + representative symbols (approximate)\n",
        files.len()
    );
    let mut out = micro_cap_chars(&header, budget_chars);
    let mut used = out.chars().count();
    for (_, path) in &files {
        if used >= budget_chars {
            break;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path.as_path())
            .to_string_lossy()
            .replace('\\', "/");
        let symbols = micro_file_symbols(path);
        let line = if symbols.is_empty() {
            format!("{rel}\n")
        } else {
            format!("{rel}: {}\n", symbols.join(", "))
        };
        let remaining = budget_chars - used;
        if line.chars().count() > remaining {
            // 最后一行只写剩余预算装得下的前缀，然后收口 —— 绝不允许超预算。
            if remaining >= 8 {
                let tail = micro_cap_chars(&line, remaining);
                out.push_str(&tail);
            }
            break;
        }
        used += line.chars().count();
        out.push_str(&line);
    }
    Some(out)
}

/// 精确截到 `max` 字符（不追加后缀，保证不超过预算）。
#[allow(dead_code)]
fn micro_cap_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect()
}

/// 收集微型 RepoMap 的源文件：跳过 `SKIP_DIRS` / 隐藏目录 / 符号链接，深度与文件数封顶。
#[allow(dead_code)]
fn micro_collect_files(dir: &Path, depth: usize, out: &mut Vec<(usize, PathBuf)>) {
    if depth > MICRO_REPO_MAP_MAX_DEPTH || out.len() >= MICRO_REPO_MAP_MAX_FILES {
        return;
    }
    let Ok(read) = fs::read_dir(dir) else { return };
    let mut entries: Vec<fs::DirEntry> = read.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    let mut subdirs: Vec<PathBuf> = Vec::new();
    for entry in entries {
        if out.len() >= MICRO_REPO_MAP_MAX_FILES {
            return;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            let name = entry.file_name().to_string_lossy().to_string();
            let skip = name.starts_with('.')
                || SKIP_DIRS
                    .iter()
                    .any(|item| item.eq_ignore_ascii_case(name.as_str()));
            if !skip {
                subdirs.push(path);
            }
        } else if file_type.is_file() {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if lang_bit(&ext) != 0 {
                out.push((depth, path));
            }
        }
    }
    for subdir in subdirs {
        micro_collect_files(&subdir, depth + 1, out);
    }
}

/// 单文件的代表性符号：只读前缀（不出全文件），最多取 `MICRO_REPO_MAP_MAX_SYMBOLS_PER_FILE` 个。
#[allow(dead_code)]
fn micro_file_symbols(path: &Path) -> Vec<String> {
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    if file
        .take(MICRO_REPO_MAP_READ_PREFIX)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Vec::new();
    }
    if is_binary(&bytes) {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut symbols = extract_symbols(&text, &ext);
    symbols.truncate(MICRO_REPO_MAP_MAX_SYMBOLS_PER_FILE);
    symbols
}

/// 单条工具结果的**预算出口**（唯一出口，由 main.rs `run_tool` 调用 —— 只有那里
/// 同时知道工具名与完整输出）。
///
/// 超过 `SPILL_THRESHOLD` 字符时把**全文**落到 `output_dir()`，上下文里只内联
/// 「头 + 尾 + 行数 + 路径」；模型要全文就自己 `Read`（带 `offset`/`limit`）或
/// `Grep` 那个文件。旧实现是硬截断：超出部分对模型**永久消失**（只有
/// `LUNAC_LOG_LEVEL=debug` 能在日志里翻到），长构建日志/整页抓取经常因此表现成
/// 「像是什么都没输出」。
///
/// 预算按工具名分流（`spill_threshold`）：`Read` 48k（对齐 800 行窗口），其余 20k。
///
/// 落盘失败（磁盘满 / 无权限）时仍按内联预算收口，只把末尾说明换成「已丢弃」——
/// 宁可让模型知道内容不全，也不能把十几万字符塞进上下文。
pub fn apply_budget(name: &str, body: String) -> String {
    let limit = spill_threshold(name);
    let total = body.chars().count();
    if total <= limit {
        return body;
    }
    let lines = body.lines().count().max(1);
    let (write_body, cut) = capped_body(&body);
    let note = match spill(name, write_body) {
        Some(path) => {
            // 落盘是「模型看不到全文」这件事的关键线索，必须留痕（只记路径与体积，不记内容）
            crate::log::info(format!(
                "tool {name} 输出超预算（{total} 字符 / {lines} 行，{}）→ {}",
                if cut { "按 1.5MB 上限截断" } else { "全文已落盘" },
                path.display()
            ));
            let path = path.display();
            if cut {
                format!(
                    "[output saved to {path} — only the first {} chars (file cap); use Read or Grep on it]",
                    write_body.chars().count()
                )
            } else {
                format!("[full output saved to {path} — use Read (with offset/limit) or Grep on it]")
            }
        }
        None => "[全文落盘失败，超出部分已丢弃]".to_string(),
    };
    match name {
        "Cmd" | "PowerShell" => {
            crate::shell_output::shell_preview(&body, total, lines, &note)
        }
        // U1-A：`Grep` 溢出入盘时，先摆一张「按文件命中分布」表 —— 否则模型
        // 只看得到头尾 8000/2000 字，命中集中在哪个文件里完全看不出来。
        "Grep" => match summarize_grep_file_hits(&body, GREP_FILE_DISTRIBUTION_TOP_N) {
            Some(dist) => format!("{dist}\n\n{}", preview(&body, total, lines, &note)),
            None => preview(&body, total, lines, &note),
        },
        _ => preview(&body, total, lines, &note),
    }
}

/// 按工具名取内联预算：`Read` 用 48k（匹配 800 行窗口），其余维持 20k。
pub(crate) fn spill_threshold(name: &str) -> usize {
    if name == "Read" {
        READ_SPILL_THRESHOLD
    } else {
        SPILL_THRESHOLD
    }
}

/// 落盘正文按字节封顶（切在字符边界上）。返回 (正文, 是否被砍)。
pub(crate) fn capped_body(body: &str) -> (&str, bool) {
    if body.len() <= MAX_SPILL_BYTES {
        return (body, false);
    }
    let mut end = MAX_SPILL_BYTES;
    while end > 0 && !body.is_char_boundary(end) {
        end -= 1;
    }
    (&body[..end], true)
}

/// U1-A：`Grep` 超预算落盘时的**按文件命中分布表**（纯函数，可单测）。
///
/// 为什么要它：一次全仓库 `Grep` 溢出入盘后，模型只看到 8000 字头 + 2000 字尾 ——
/// 命中到底集中在哪几个文件里完全看不出来，于是它只能猜着再发一轮 `Grep`（白烧轮次）。
/// 这里把完整输出里的 `path:line:内容` 逐行折叠成 `path → hits`，按命中数降序
/// （同数按路径字典序）取前 `top_n` 个文件，直接顶在预览前面。
///
/// 路径解析要经得起 Windows 盘符：`D:\cc\a.rs:10:foo` 里的 drive 冒号**不是**
/// 「路径 / 行号」分隔符 —— 先吃掉 `X:` 前缀再找分隔符。
/// 一个文件都认不出来时返回 `None`（例如非 `Grep` 的日志类溢出）。
pub(crate) fn summarize_grep_file_hits(full_output: &str, top_n: usize) -> Option<String> {
    if top_n == 0 {
        return None;
    }
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for line in full_output.lines() {
        let Some((path, _line_no)) = split_grep_hit_path(line) else {
            continue;
        };
        *counts.entry(path).or_insert(0) += 1;
    }
    if counts.is_empty() {
        return None;
    }
    let total_files = counts.len();
    let mut ranked: Vec<(&str, usize)> = counts.into_iter().collect();
    // 命中数降序；同数按路径字典序（稳定、可重现）。
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    ranked.truncate(top_n);
    let mut out = format!(
        "[Grep file distribution — {total_files} total files, top {top_n} by hits]"
    );
    for (path, hits) in ranked {
        out.push_str(&format!("\n- {path}: {hits} hits"));
    }
    Some(out)
}

/// 把一行 `Grep` 输出拆成 `(路径, 行号)`：`path:line:...`。
///
/// Windows 盘符（`D:\` / `D:/`）开头的路径先跳过那两个字符，再从剩下的部分
/// 找 `:<数字>:` 分隔符 —— 否则 drive 冒号会被误当成路径／行号的边界。
fn split_grep_hit_path(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_end();
    if line.is_empty() {
        return None;
    }
    // 搜索起点：跳过可选的 Windows 盘符前缀（`D:` / `d:`）。
    let start = if line.len() >= 2 {
        let b = line.as_bytes();
        if b[0].is_ascii_alphabetic() && b[1] == b':' {
            2
        } else {
            0
        }
    } else {
        0
    };
    // 从 `start` 起找第一个 `:<数字>:`（路径本身不能含这个形态）。
    let bytes = line.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b':' {
            let digits_start = i + 1;
            let mut j = digits_start;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > digits_start && j < bytes.len() && bytes[j] == b':' {
                let path = &line[..i];
                if path.is_empty() {
                    return None;
                }
                return Some((path, &line[digits_start..j]));
            }
        }
        i += 1;
    }
    None
}

/// 预览文本（纯函数，便于单测）：头 `INLINE_HEAD_CHARS` + 省略提示 + 尾 `INLINE_TAIL_CHARS` + 说明。
pub(crate) fn preview(body: &str, total: usize, lines: usize, note: &str) -> String {
    let head: String = body.chars().take(INLINE_HEAD_CHARS).collect();
    let tail: String = body
        .chars()
        .skip(total.saturating_sub(INLINE_TAIL_CHARS))
        .collect();
    let omitted = total.saturating_sub(INLINE_HEAD_CHARS + INLINE_TAIL_CHARS);
    format!("{head}\n\n… [{omitted} chars omitted — {total} chars / {lines} lines in total]\n\n{tail}\n\n{note}")
}

/// 落盘目录：`LUNAC_TOOL_OUTPUTS_DIR` 优先（R2 宿主注入 `<root>/cache/tool-outputs`），
/// 否则回退 `<exe 根>\temp\tool-outputs`（老宿主口径）。
pub fn output_dir() -> PathBuf {
    if let Ok(raw) = std::env::var("LUNAC_TOOL_OUTPUTS_DIR") {
        let raw = raw.trim();
        if !raw.is_empty() {
            return PathBuf::from(raw);
        }
    }
    crate::log::log_dir()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("tool-outputs")
}

/// 启动时调用：建目录、清 7 天前的落盘输出，返回目录路径 —— main.rs 要把它
/// 塞进 `Ctx.add_dirs`，否则工作区锁（默认 project 档）会让模型读不到自己的全量输出。
pub fn prepare_output_dir() -> PathBuf {
    let dir = output_dir();
    match fs::create_dir_all(&dir) {
        Ok(()) => purge_old(&dir),
        Err(e) => crate::log::warn(format!(
            "tool-outputs: 建目录失败 {}: {e}",
            dir.display()
        )),
    }
    dir
}

/// worktree 落点根（CMD-047A）：`LUNAC_WORKTREES_DIR` 优先（= `<exe 根>\sandbox\worktrees`），
/// 回退从 `log::log_dir()` 的父目录派生的 `worktrees`（老宿主口径，`<exe 根>\temp\worktrees`）。
///
/// **为什么不建在 `<cwd>\.lunac-worktrees`**：那会在用户仓库里显出一个未跟踪目录。改到
/// 应用自己的数据根后，用户仓库保持干净（对应 `EnterWorktree` 的迁移，见 [`enter_worktree`]）。
pub fn worktree_root() -> PathBuf {
    if let Ok(raw) = std::env::var("LUNAC_WORKTREES_DIR") {
        let raw = raw.trim();
        if !raw.is_empty() {
            return PathBuf::from(raw);
        }
    }
    crate::log::log_dir()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("worktrees")
}

/// 启动时调用：建目录并返回路径 —— main.rs 要把它塞进 `Ctx.add_dirs`。
///
/// 理由同 [`prepare_output_dir`]：worktree 落在**工作区之外**（数据根），不进 `add_dirs`
/// 的话，默认 project 档的工作区锁（`guard`）会把 worktree 内的写直接拒掉。
pub fn prepare_worktree_dir() -> PathBuf {
    let dir = worktree_root();
    if let Err(e) = fs::create_dir_all(&dir) {
        crate::log::warn(format!("worktrees: 建目录失败 {}: {e}", dir.display()));
    }
    dir
}

/// 清理超过 `KEEP_DAYS` 的落盘输出（与落盘日志同口径，按修改时间）。失败一律忽略。
pub(crate) fn purge_old(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let Some(cutoff) = SystemTime::now().checked_sub(Duration::from_secs(KEEP_DAYS * 86_400))
    else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("txt") {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if modified < cutoff {
            let _ = fs::remove_file(&path);
        }
    }
}

/// 落盘文件的进程内序号：只读工具并行后会**同一毫秒落多个文件**，毫秒精度不够用。
pub(crate) static SPILL_SEQ: AtomicUsize = AtomicUsize::new(0);

/// 全文写盘，返回路径；文件名 `{毫秒}-{pid}-{序号}-{工具名}.txt`。
///
/// 文件名带 `pid`（CMD-046）：`main` / `pet` / `side` 三个 agent 进程共用同一个
/// `temp/tool-outputs` 时，各自的进程内序号都从 0 开始、毫秒也常常撞上，光靠
/// 毫秒+序号会互相覆盖（后写的胜出，读到一个**别的会话**的输出）。
pub(crate) fn spill(name: &str, body: &str) -> Option<PathBuf> {
    let dir = output_dir();
    if let Err(e) = fs::create_dir_all(&dir) {
        crate::log::warn(format!("tool-outputs: 建目录失败 {}: {e}", dir.display()));
        return None;
    }
    let millis = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    let seq = SPILL_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(spill_file_name(millis, seq, name));
    match fs::write(&path, body) {
        Ok(()) => Some(path),
        Err(e) => {
            crate::log::warn(format!("tool-outputs: 写 {} 失败: {e}", path.display()));
            None
        }
    }
}

/// 落盘文件名：`{毫秒}-{pid}-{序号}-{工具名}.txt`。
///
/// 纯函数（不碰磁盘），所以「多进程不许撞名」这条可以被单测直接钉住。
pub(crate) fn spill_file_name(millis: u128, seq: usize, name: &str) -> String {
    format!("{millis}-{}-{seq}-{}.txt", std::process::id(), safe_name(name))
}

/// 工具名 → 文件名安全片段（MCP 工具名形如 `mcp__x`，仍统一过滤）
pub(crate) fn safe_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

