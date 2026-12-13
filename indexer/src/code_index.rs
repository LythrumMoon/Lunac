//! M2（2026-12-08）：基于 Tree-sitter 的主流语言代码结构索引。
//!
//! 目标不是做 LSP，也不是做类型检查器 —— 只回答三个高频问题：
//!   1. 这个文件里有哪些函数 / 结构体 / 类 / trait / interface / impl / enum / const / type？
//!   2. 某个名字的定义在哪个文件的哪几行？
//!   3. 把某个符号的完整源码按行号原样取回来（而不是让模型盲读 2000 行大文件）。
//!
//! 纪律：
//!   · 只读本地文件，不写盘、不发请求；
//!   · 严格复用 [`crate::file_indexer::SKIP_DIRS`]，不单独维护第二份重目录表；
//!   · 单文件 > 1 MB 直接跳过 AST 解析（大仓库里通常是生成物 / minified 产物）；
//!   · 目录遍历深度上限 12、单次索引文件上限 8000，避免一次调用把 CPU 打满。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use tree_sitter::{Language, Node, Parser};

use crate::file_indexer::SKIP_DIRS;

/// 单文件大小上限：超过就不做 AST 解析（与路线图的 > 1 MB 跳过一致）。
const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// 代码索引**额外**跳过的目录（在 [`SKIP_DIRS`] 之外）。
///
/// 这些目录不是「当前工作区源码」，但经常躺在仓库根下、且体量巨大：
/// 随包工具链、参考副本、归档 / 发布产物、模型与截图缓存。全量递归它们会让
/// `lunac-master` 这种仓库一次索引 7000+ 文件 / 50 万符号（实测 6 分钟），
/// 与 M2 的 `< 2.5 s` 门禁直接冲突。
///
/// 注意：这里**不改** `file_indexer::SKIP_DIRS` —— 全局文件搜索仍应能找到
/// 这些目录里的用户文件；只有代码符号索引按「源码树」口径跳过。
const CODE_EXTRA_SKIP_DIRS: &[&str] = &[
    "mingw64",           // 随包 MinGW 工具链（include 里有几千个系统头）
    "_reference",        // 参考实现副本，不是当前工程源码
    "archive",           // 历史归档
    "release",           // 构建 / 发布产物
    "local-models",      // 本地模型权重
    ".screenshots",      // 截图产物
    ".trae-html-share-packages",
    ".vscode",
    // 常见 vendored / 生成目录（通用项目也能受益）。
    "vendor",
    "third_party",
    "third-party",
    "3rdparty",
    "external",
    "out",
    "obj",
    "coverage",
    ".next",
    ".nuxt",
    ".svelte-kit",
    "bower_components",
    ".yarn",
    ".pnpm-store",
];

fn is_skipped_dir(name: &str) -> bool {
    SKIP_DIRS.contains(&name) || CODE_EXTRA_SKIP_DIRS.contains(&name)
}
/// 目录遍历深度上限（根目录深度 = 0）。
const MAX_DEPTH: usize = 12;
/// 单次目录索引的文件上限（按扩展名命中的候选文件计数）。
const MAX_FILES: usize = 8000;
/// `find_symbol` 的默认返回条数。
const DEFAULT_FIND_LIMIT: usize = 25;
/// 单根目录索引的进程内缓存 TTL。目录 mtime 只能反映直接子项变化，因此用
/// 有界 TTL 兜住嵌套目录的修改；到期后下一次查询自然重建。
const ROOT_CACHE_TTL: Duration = Duration::from_secs(30);
/// 符号签名最大字符数（单行、避免把整段函数头灌进上下文）。
const MAX_SIGNATURE_CHARS: usize = 160;

/// 一个代码符号（函数 / 方法 / 结构体 / 类 / ...）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CodeSymbol {
    /// 文件路径（调用方传入的路径拼出来的 display 字符串）。
    pub file: String,
    /// 符号名（`impl Foo` 取 `Foo`，方法取方法名）。
    pub name: String,
    /// 种类：`function` / `method` / `struct` / `class` / `trait` / `interface` /
    /// `impl` / `enum` / `const` / `type`。
    pub kind: String,
    /// 1-based 起始行（含）。
    pub start_line: usize,
    /// 1-based 结束行（含）。
    pub end_line: usize,
    /// 单行签名（取节点文本第一行并截断到 160 字符）。
    pub signature: String,
    /// 最近的外层符号名（方法 → impl/class/trait；嵌套函数 → 外层函数）。
    pub parent: Option<String>,
}

/// 一次目录索引的可观测性数据。
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct CodeIndexStats {
    pub files_parsed: usize,
    pub files_skipped: usize,
    pub symbols_extracted: usize,
    pub parse_total_ms: u64,
    pub parse_p95_ms_per_file: f64,
    pub index_heap_estimate_kb: usize,
}

/// 支持的语言。扩展名映射是唯一入口，别在别处再散落一份 match。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lang {
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
    C,
}

impl Lang {
    fn for_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Some(Lang::Rust),
            "ts" => Some(Lang::TypeScript),
            "tsx" => Some(Lang::Tsx),
            "js" | "jsx" | "mjs" | "cjs" => Some(Lang::JavaScript),
            "py" => Some(Lang::Python),
            "go" => Some(Lang::Go),
            "c" | "h" => Some(Lang::C),
            _ => None,
        }
    }

    fn language(self) -> Language {
        match self {
            Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
            Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Lang::Python => tree_sitter_python::LANGUAGE.into(),
            Lang::Go => tree_sitter_go::LANGUAGE.into(),
            Lang::C => tree_sitter_c::LANGUAGE.into(),
        }
    }
}

// ── 单文件缓存（mtime + size）───────────────────────────────────────

#[derive(Clone)]
struct OutlineCacheEntry {
    mtime: Option<SystemTime>,
    len: u64,
    symbols: Vec<CodeSymbol>,
}

fn outline_cache() -> &'static Mutex<HashMap<PathBuf, OutlineCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, OutlineCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 解析单个文件并返回其符号大纲。
///
/// 进程内按 `(路径, mtime, size)` 缓存：同一文件未修改时重复调用是纯内存读取。
/// 不支持的扩展名 / 超过 1 MB / 读取失败都返回可读的错误，而不是 panic。
pub fn outline_file(path: &Path) -> Result<Vec<CodeSymbol>, String> {
    let lang = Lang::for_path(path)
        .ok_or_else(|| format!("unsupported source file (no tree-sitter grammar): {}", path.display()))?;
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_dir() {
        return Err(format!("{} is a directory, not a source file", path.display()));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!(
            "{} is larger than {} bytes; AST indexing is skipped (use Read with offset/limit or Grep)",
            path.display(),
            MAX_FILE_BYTES
        ));
    }
    let mtime = meta.modified().ok();
    if let Ok(cache) = outline_cache().lock() {
        if let Some(hit) = cache.get(path) {
            if hit.mtime == mtime && hit.len == meta.len() {
                return Ok(hit.symbols.clone());
            }
        }
    }

    let source = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let symbols = parse_symbols(lang, &source, &path.display().to_string())?;
    if let Ok(mut cache) = outline_cache().lock() {
        cache.insert(
            path.to_path_buf(),
            OutlineCacheEntry {
                mtime,
                len: meta.len(),
                symbols: symbols.clone(),
            },
        );
    }
    Ok(symbols)
}

/// M4（2026-12-09）语义索引复用的稳定入口：按 AST 边界提取单文件符号。
///
/// 与 [`outline_file`] 完全同一条实现（共享进程内 `(路径, mtime, size)` 缓存），
/// 这里单独给出一个语义清晰的名字，避免 M4 直接绑死在「大纲」这个展示口径上。
pub fn extract_file_symbols(path: &Path) -> Result<Vec<CodeSymbol>, String> {
    outline_file(path)
}

fn parse_symbols(lang: Lang, source: &[u8], file: &str) -> Result<Vec<CodeSymbol>, String> {
    let mut parser = Parser::new();
    parser
        .set_language(&lang.language())
        .map_err(|e| format!("cannot load tree-sitter grammar: {e}"))?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| "tree-sitter returned no tree".to_string())?;
    let root = tree.root_node();
    let mut out = Vec::new();
    collect_symbols(lang, root, source, file, &mut out);
    out.sort_by(|a, b| {
        a.start_line
            .cmp(&b.start_line)
            .then_with(|| b.end_line.cmp(&a.end_line))
            .then_with(|| a.name.cmp(&b.name))
    });
    // 同一位置、同名的节点只保留一条（C 里 `declaration` 与内层 declarator 偶尔会重复命中）。
    out.dedup_by(|a, b| {
        a.start_line == b.start_line
            && a.end_line == b.end_line
            && a.kind == b.kind
            && a.name == b.name
            && a.parent == b.parent
    });
    Ok(out)
}

/// 深度优先遍历 AST：命中一个符号就把它当作后续子节点的 parent。
fn collect_symbols(
    lang: Lang,
    root: Node<'_>,
    source: &[u8],
    file: &str,
    out: &mut Vec<CodeSymbol>,
) {
    let mut stack: Vec<(Node<'_>, Option<String>)> = vec![(root, None)];
    while let Some((node, parent)) = stack.pop() {
        let mut child_parent = parent.clone();
        if let Some((kind, name)) = symbol_for(lang, node, source) {
            let start_line = node.start_position().row + 1;
            let end_line = node.end_position().row + 1;
            let signature = signature_of(node, source);
            out.push(CodeSymbol {
                file: file.to_string(),
                name: name.clone(),
                kind: kind.to_string(),
                start_line,
                end_line,
                signature,
                parent: parent.clone(),
            });
            child_parent = Some(name);
        }
        // 只看具名节点：标点 / 关键字等匿名 token 不可能是符号，跳过它们能少走
        // 一大半 AST 节点。**不要**为每个节点 `collect()` 一个临时 Vec —— 大文件有
        // 几十万节点，逐节点分配是探针耗时的主要来源。直接压进共享栈即可（顺序无关，
        // 最终按行号排序）。
        let mut cursor = node.walk();
        if cursor.goto_first_child() {
            loop {
                let child = cursor.node();
                if child.is_named() {
                    stack.push((child, child_parent.clone()));
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
    }
}

/// 最近的「结构容器」节点：跳过 `block` / `declaration_list` 这类无名字的 body 包裹层。
///
/// 为什么不能只看 `node.parent()`：Rust 的 `impl` / `trait` 体是 `declaration_list`，
/// Python 的类体是 `block` —— 直接看父节点会把方法误判成顶层函数。
fn enclosing_container_kind(node: Node<'_>) -> &'static str {
    let mut current = node.parent();
    while let Some(parent) = current {
        let kind = parent.kind();
        if matches!(
            kind,
            "block"
                | "declaration_list"
                | "statement_block"
                | "field_declaration_list"
                // Python `@decorator` 包一层 `decorated_definition`，不能让它遮住类容器。
                | "decorated_definition"
        ) {
            current = parent.parent();
            continue;
        }
        return kind;
    }
    ""
}

/// 判断一个 AST 节点是不是符号，并给出 `(kind, name)`。
fn symbol_for(lang: Lang, node: Node<'_>, source: &[u8]) -> Option<(&'static str, String)> {
    let kind = match lang {
        Lang::Rust => match node.kind() {
            "function_item" | "function_signature_item" => {
                // 只在函数节点上才向上找容器（impl / trait / 顶层模块）。
                // 不能放在 `symbol_for` 入口：那会对每一个 AST 节点都走一遍祖先链。
                if matches!(
                    enclosing_container_kind(node),
                    "impl_item" | "trait_item"
                ) {
                    "method"
                } else {
                    "function"
                }
            }
            "struct_item" => "struct",
            "trait_item" => "trait",
            "impl_item" => "impl",
            "enum_item" => "enum",
            "const_item" | "static_item" => "const",
            "type_item" => "type",
            _ => return None,
        },
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => match node.kind() {
            "function_declaration" | "generator_function_declaration" => "function",
            "method_definition" => "method",
            "class_declaration" | "abstract_class_declaration" => "class",
            "interface_declaration" => "interface",
            "enum_declaration" => "enum",
            "type_alias_declaration" => "type",
            "variable_declarator" => {
                let decl_kind = node.parent().map(|p| p.kind()).unwrap_or("");
                if !matches!(decl_kind, "lexical_declaration" | "variable_declaration") {
                    return None;
                }
                if is_function_value(node) {
                    // 函数值无论声明在顶层还是嵌在函数/组件体内都是符号：
                    // React 组件里的 `const handler = () => {}`（如 `stepTrack`）
                    // 正是 ReadSymbol 的主要目标。层级由最近的祖先符号充当 parent。
                    "function"
                } else {
                    // 普通 const/let 只索引顶层声明，避免把局部变量塞进大纲。
                    let grandparent = node
                        .parent()
                        .and_then(|p| p.parent())
                        .map(|p| p.kind())
                        .unwrap_or("");
                    if !matches!(
                        grandparent,
                        "program"
                            | "module"
                            | "export_statement"
                            | "ambient_declaration"
                            | "internal_module"
                    ) {
                        return None;
                    }
                    "const"
                }
            }
            "public_field_definition" | "field_definition" => {
                if is_function_value(node) {
                    "method"
                } else {
                    return None;
                }
            }
            _ => return None,
        },
        Lang::Python => match node.kind() {
            "function_definition" => {
                if enclosing_container_kind(node) == "class_definition" {
                    "method"
                } else {
                    "function"
                }
            }
            "class_definition" => "class",
            _ => return None,
        },
        Lang::Go => match node.kind() {
            "function_declaration" => "function",
            "method_declaration" => "method",
            "type_spec" => match node
                .child_by_field_name("type")
                .map(|n| n.kind())
                .unwrap_or("")
            {
                "struct_type" => "struct",
                "interface_type" => "interface",
                _ => "type",
            },
            "const_spec" => "const",
            _ => return None,
        },
        Lang::C => match node.kind() {
            "function_definition" => "function",
            "struct_specifier" if node.child_by_field_name("body").is_some() => "struct",
            "union_specifier" if node.child_by_field_name("body").is_some() => "struct",
            "enum_specifier" if node.child_by_field_name("body").is_some() => "enum",
            "type_definition" => "type",
            "preproc_def" => "const",
            // 头文件里大量只有原型没有定义；把它们也当 function 索引，才能定位到声明。
            "declaration" if has_function_declarator(node) => "function",
            _ => return None,
        },
    };
    let name = symbol_name(lang, node, source)?;
    Some((kind, name))
}

fn is_function_value(node: Node<'_>) -> bool {
    node.child_by_field_name("value")
        .map(|v| {
            matches!(
                v.kind(),
                "arrow_function" | "function_expression" | "function" | "generator_function"
            )
        })
        .unwrap_or(false)
}

fn has_function_declarator(node: Node<'_>) -> bool {
    node.child_by_field_name("declarator")
        .map(|d| d.kind() == "function_declarator")
        .unwrap_or(false)
}

fn symbol_name(lang: Lang, node: Node<'_>, source: &[u8]) -> Option<String> {
    match (lang, node.kind()) {
        (Lang::Rust, "impl_item") => node
            .child_by_field_name("type")
            .map(|n| base_type_name(&node_text(n, source)))
            .filter(|s| !s.is_empty()),
        // C：定义 / 声明 / typedef 的名字都藏在 declarator 里。
        (Lang::C, "function_definition" | "declaration" | "type_definition") => node
            .child_by_field_name("declarator")
            .and_then(|d| first_identifier(d, source)),
        _ => {
            let raw = node.child_by_field_name("name")?;
            let text = node_text(raw, source);
            let cleaned = clean_name(&text);
            if cleaned.is_empty() {
                None
            } else {
                Some(cleaned)
            }
        }
    }
}

fn first_identifier<'a>(node: Node<'a>, source: &[u8]) -> Option<String> {
    if is_identifier_kind(node.kind()) {
        let text = clean_name(&node_text(node, source));
        return if text.is_empty() { None } else { Some(text) };
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(found) = first_identifier(child, source) {
            return Some(found);
        }
    }
    None
}

fn is_identifier_kind(kind: &str) -> bool {
    matches!(
        kind,
        "identifier"
            | "type_identifier"
            | "field_identifier"
            | "property_identifier"
            | "namespace_identifier"
            | "scoped_type_identifier"
            | "primitive_type"
    )
}

fn node_text(node: Node<'_>, source: &[u8]) -> String {
    node.utf8_text(source).unwrap_or("").to_string()
}

/// 名称清理：去掉泛型 / 数组 / 参数列表后缀，保留可读的基名。
fn clean_name(raw: &str) -> String {
    let mut s = raw.trim();
    for cut in ['<', '[', '('] {
        if let Some(pos) = s.find(cut) {
            s = &s[..pos];
        }
    }
    s.trim().trim_start_matches('&').trim().to_string()
}

/// `Foo<T>` / `&'a dyn Foo` 这类 impl 目标取基名（`Foo`）。
fn base_type_name(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some(pos) = s.find('<') {
        s = &s[..pos];
    }
    let s = s.trim().trim_start_matches('&').trim();
    // `dyn Foo` / `Box<Foo>` 已被泛型截断；这里处理 `dyn Foo` 这种带空格的形态。
    s.split_whitespace().last().unwrap_or(s).trim().to_string()
}

fn signature_of(node: Node<'_>, source: &[u8]) -> String {
    // 只切第一行，**不要**先把整个节点文本 `to_string()`：一个 500 KB 的
    // class / impl 会因此无谓复制 500 KB，乘上几千个符号就是探针 20 s 的来源之一。
    let range = node.byte_range();
    let slice = source.get(range).unwrap_or(&[]);
    let end = slice
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(slice.len());
    let first = String::from_utf8_lossy(&slice[..end]);
    let first = first.trim();
    if first.chars().count() > MAX_SIGNATURE_CHARS {
        first.chars().take(MAX_SIGNATURE_CHARS).collect()
    } else {
        first.to_string()
    }
}

// ── 读取符号源码 ────────────────────────────────────────────────────

/// 在单个文件里按名字找符号，并返回 `(符号, 带行号的源码切片)`。
///
/// 匹配顺序：精确匹配（`name` / `Parent::name`）→ 大小写不敏感 → `Parent::name` 后缀。
/// 返回第一档的全部命中（同一档内可能有多处重载 / 同名方法）。
pub fn read_symbol(path: &Path, symbol_name: &str) -> Result<Vec<(CodeSymbol, String)>, String> {
    let query = symbol_name.trim();
    if query.is_empty() {
        return Err("symbol name is empty".into());
    }
    let symbols = outline_file(path)?;
    let matches = pick_symbol_matches(&symbols, query);
    if matches.is_empty() {
        return Err(format!(
            "symbol '{query}' not found in {} ({} symbols indexed); run CodeOutline to see available names",
            path.display(),
            symbols.len()
        ));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::with_capacity(matches.len());
    for symbol in matches {
        let start = symbol.start_line.saturating_sub(1);
        let end = symbol.end_line.min(lines.len());
        let mut body = String::new();
        for (offset, line) in lines[start..end].iter().enumerate() {
            body.push_str(&format!("{}\t{}\n", start + offset + 1, line));
        }
        out.push((symbol.clone(), body));
    }
    Ok(out)
}

fn pick_symbol_matches<'a>(symbols: &'a [CodeSymbol], query: &str) -> Vec<&'a CodeSymbol> {
    let qlow = query.to_ascii_lowercase();
    let exact: Vec<&CodeSymbol> = symbols
        .iter()
        .filter(|s| s.name == query || qualified_name(s) == query)
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    let ci: Vec<&CodeSymbol> = symbols
        .iter()
        .filter(|s| {
            s.name.to_ascii_lowercase() == qlow || qualified_name(s).to_ascii_lowercase() == qlow
        })
        .collect();
    if !ci.is_empty() {
        return ci;
    }
    symbols
        .iter()
        .filter(|s| {
            let qualified = qualified_name(s);
            qualified == query
                || qualified.ends_with(&format!("::{query}"))
                || qualified.to_ascii_lowercase().ends_with(&format!("::{}", qlow))
        })
        .collect()
}

fn qualified_name(symbol: &CodeSymbol) -> String {
    match &symbol.parent {
        Some(parent) => format!("{parent}::{}", symbol.name),
        None => symbol.name.clone(),
    }
}

// ── 目录索引 ────────────────────────────────────────────────────────

/// 遍历目录并提取全部符号。跳过 [`SKIP_DIRS`]、> 1 MB 文件，深度 ≤ 12、文件 ≤ 8000。
pub fn index_directory(root: &Path) -> (Vec<CodeSymbol>, CodeIndexStats) {
    let started = Instant::now();
    let mut symbols = Vec::new();
    let mut per_file_ms = Vec::new();
    let mut files_parsed = 0usize;
    let mut files_skipped = 0usize;
    let mut files_seen = 0usize;

    if root.is_dir() {
        walk_directory(
            root,
            0,
            &mut files_seen,
            &mut files_parsed,
            &mut files_skipped,
            &mut symbols,
            &mut per_file_ms,
        );
    } else {
        files_skipped += 1;
    }

    symbols.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then_with(|| a.start_line.cmp(&b.start_line))
            .then_with(|| a.name.cmp(&b.name))
    });
    per_file_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let stats = CodeIndexStats {
        files_parsed,
        files_skipped,
        symbols_extracted: symbols.len(),
        parse_total_ms: started.elapsed().as_millis() as u64,
        parse_p95_ms_per_file: percentile95(&per_file_ms),
        index_heap_estimate_kb: estimate_heap_kb(&symbols),
    };
    (symbols, stats)
}

#[allow(clippy::too_many_arguments)]
fn walk_directory(
    dir: &Path,
    depth: usize,
    files_seen: &mut usize,
    files_parsed: &mut usize,
    files_skipped: &mut usize,
    symbols: &mut Vec<CodeSymbol>,
    per_file_ms: &mut Vec<f64>,
) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        *files_skipped += 1;
        return;
    };
    for entry in entries.flatten() {
        if *files_seen >= MAX_FILES {
            return;
        }
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if is_skipped_dir(&name) {
                continue;
            }
            walk_directory(
                &path,
                depth + 1,
                files_seen,
                files_parsed,
                files_skipped,
                symbols,
                per_file_ms,
            );
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let Some(lang) = Lang::for_path(&path) else {
            continue;
        };
        *files_seen += 1;
        let Ok(meta) = entry.metadata() else {
            *files_skipped += 1;
            continue;
        };
        if meta.len() > MAX_FILE_BYTES {
            *files_skipped += 1;
            continue;
        }
        let file_started = Instant::now();
        let Ok(source) = std::fs::read(&path) else {
            *files_skipped += 1;
            continue;
        };
        let file_name = path.display().to_string();
        match parse_symbols(lang, &source, &file_name) {
            Ok(mut found) => {
                *files_parsed += 1;
                per_file_ms.push(file_started.elapsed().as_secs_f64() * 1000.0);
                symbols.append(&mut found);
            }
            Err(_) => *files_skipped += 1,
        }
    }
}

fn percentile95(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let index = ((values.len() as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(values.len() - 1);
    values[index]
}

fn estimate_heap_kb(symbols: &[CodeSymbol]) -> usize {
    let mut bytes = symbols.len() * std::mem::size_of::<CodeSymbol>();
    for symbol in symbols {
        bytes += symbol.file.capacity()
            + symbol.name.capacity()
            + symbol.kind.capacity()
            + symbol.signature.capacity()
            + symbol.parent.as_ref().map(|p| p.capacity()).unwrap_or(0);
    }
    // 向上取整：即使只有一条符号，也要如实报 >= 1 KB，避免探针显示「零内存」。
    (bytes + 1023) / 1024
}

// ── 跨文件符号检索（带按根目录缓存）─────────────────────────────────

struct RootCacheEntry {
    built: Instant,
    symbols: Vec<CodeSymbol>,
}

fn root_cache() -> &'static Mutex<HashMap<PathBuf, RootCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, RootCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 在工作区 / 指定范围内按名字检索符号定义。
///
/// `scope` 可以是目录或单个文件；`limit` 默认 25（0 也按默认处理）。
/// 排序：精确匹配 > 前缀 > 子串（全部大小写不敏感），同档按文件与行号稳定排序。
pub fn find_symbol(
    root: &Path,
    query: &str,
    scope: Option<&Path>,
    limit: usize,
) -> Result<Vec<CodeSymbol>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("symbol query is empty".into());
    }
    if !root.exists() {
        return Err(format!("workspace root does not exist: {}", root.display()));
    }
    let limit = if limit == 0 { DEFAULT_FIND_LIMIT } else { limit.min(500) };

    let symbols = match scope {
        Some(scope_path) => {
            let resolved = if scope_path.is_absolute() {
                scope_path.to_path_buf()
            } else {
                root.join(scope_path)
            };
            if resolved.is_file() {
                outline_file(&resolved)?
            } else if resolved.is_dir() {
                cached_index(&resolved)
            } else {
                return Err(format!("scope does not exist: {}", resolved.display()));
            }
        }
        None => cached_index(root),
    };

    let qlow = query.to_ascii_lowercase();
    let mut ranked: Vec<(u8, &CodeSymbol)> = symbols
        .iter()
        .filter_map(|symbol| {
            let qualified = qualified_name(symbol);
            let name_low = symbol.name.to_ascii_lowercase();
            let qualified_low = qualified.to_ascii_lowercase();
            let tier = if symbol.name == query || qualified == query {
                0
            } else if name_low == qlow || qualified_low == qlow {
                1
            } else if name_low.starts_with(&qlow)
                || qualified_low.starts_with(&qlow)
                || qualified_low.ends_with(&format!("::{qlow}"))
            {
                2
            } else if name_low.contains(&qlow) || qualified_low.contains(&qlow) {
                3
            } else {
                return None;
            };
            Some((tier, symbol))
        })
        .collect();
    ranked.sort_by(|(tier_a, a), (tier_b, b)| {
        tier_a
            .cmp(tier_b)
            .then_with(|| a.file.cmp(&b.file))
            .then_with(|| a.start_line.cmp(&b.start_line))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(ranked
        .into_iter()
        .take(limit)
        .map(|(_, symbol)| symbol.clone())
        .collect())
}

fn cached_index(root: &Path) -> Vec<CodeSymbol> {
    let key = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if let Ok(cache) = root_cache().lock() {
        if let Some(entry) = cache.get(&key) {
            if entry.built.elapsed() < ROOT_CACHE_TTL {
                return entry.symbols.clone();
            }
        }
    }
    let (symbols, _stats) = index_directory(root);
    if let Ok(mut cache) = root_cache().lock() {
        cache.insert(
            key,
            RootCacheEntry {
                built: Instant::now(),
                symbols: symbols.clone(),
            },
        );
    }
    symbols
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "lunac_code_index_{}_{}_{}",
                tag,
                std::process::id(),
                id
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn write(&self, rel: &str, content: &str) -> PathBuf {
            let path = self.path.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create parent");
            }
            std::fs::write(&path, content).expect("write test file");
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn names(symbols: &[CodeSymbol]) -> Vec<String> {
        symbols.iter().map(|s| s.name.clone()).collect()
    }

    fn find<'a>(symbols: &'a [CodeSymbol], name: &str) -> &'a CodeSymbol {
        symbols
            .iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("symbol {name} not found in {:?}", names(symbols)))
    }

    #[test]
    fn rust_extracts_top_level_and_nested_symbols() {
        let dir = TempDir::new("rust");
        let path = dir.write(
            "lib.rs",
            "pub struct Foo { pub a: i32 }\n\
             impl Foo {\n\
                 pub fn new(a: i32) -> Self {\n\
                     Self { a }\n\
                 }\n\
             }\n\
             pub trait Bar {\n\
                 fn bar(&self);\n\
             }\n\
             pub enum E { A }\n\
             pub const MAX: usize = 3;\n\
             pub type Alias = u8;\n\
             fn top() {}\n",
        );
        let symbols = outline_file(&path).expect("outline rust");
        assert_eq!(find(&symbols, "Foo").kind, "struct");
        let new = find(&symbols, "new");
        assert_eq!(new.kind, "method");
        assert_eq!(new.parent.as_deref(), Some("Foo"));
        assert_eq!(new.start_line, 3);
        assert_eq!(new.end_line, 5);
        assert_eq!(find(&symbols, "Bar").kind, "trait");
        assert_eq!(find(&symbols, "bar").kind, "method");
        assert_eq!(find(&symbols, "E").kind, "enum");
        assert_eq!(find(&symbols, "MAX").kind, "const");
        assert_eq!(find(&symbols, "Alias").kind, "type");
        assert_eq!(find(&symbols, "top").kind, "function");
        assert!(new.signature.contains("pub fn new"));
        assert!(!new.signature.contains('\n'));
    }

    #[test]
    fn typescript_and_tsx_extract_symbols() {
        let dir = TempDir::new("ts");
        let ts = dir.write(
            "repo.ts",
            "export interface User { id: number }\n\
             export type ID = number;\n\
             export enum Color { Red }\n\
             export class Repo {\n\
                 constructor() {}\n\
                 async load(id: ID): Promise<User> {\n\
                     return { id };\n\
                 }\n\
             }\n\
             export function make(id: ID): User {\n\
                 return { id };\n\
             }\n\
             export const helper = (x: number) => x + 1;\n",
        );
        let symbols = outline_file(&ts).expect("outline ts");
        assert_eq!(find(&symbols, "User").kind, "interface");
        assert_eq!(find(&symbols, "ID").kind, "type");
        assert_eq!(find(&symbols, "Color").kind, "enum");
        assert_eq!(find(&symbols, "Repo").kind, "class");
        assert_eq!(find(&symbols, "load").kind, "method");
        assert_eq!(find(&symbols, "load").parent.as_deref(), Some("Repo"));
        assert_eq!(find(&symbols, "make").kind, "function");
        assert_eq!(find(&symbols, "helper").kind, "function");

        let tsx = dir.write(
            "view.tsx",
            "export function Widget() {\n\
                 return <div>hi</div>;\n\
             }\n\
             export class Panel {\n\
                 render() { return <span />; }\n\
             }\n",
        );
        let symbols = outline_file(&tsx).expect("outline tsx");
        assert_eq!(find(&symbols, "Widget").kind, "function");
        assert_eq!(find(&symbols, "Panel").kind, "class");
        assert_eq!(find(&symbols, "render").kind, "method");
        assert_eq!(find(&symbols, "render").parent.as_deref(), Some("Panel"));
    }

    #[test]
    fn tsx_extracts_nested_arrow_function_handlers() {
        let dir = TempDir::new("tsx_nested");
        let path = dir.write(
            "MusicWindow.tsx",
            "export default function MusicWindow() {\n\
             const update = (value: number) => value + 1;\n\
             const stepTrack = (delta: number) => {\n\
                 update(delta);\n\
             };\n\
             const load = function (id: string) {\n\
                 return id;\n\
             };\n\
             const cache = new Map<string, number>();\n\
             return <div onClick={stepTrack}>{cache.size}</div>;\n\
             }\n",
        );
        let symbols = outline_file(&path).expect("outline tsx nested");
        let step = find(&symbols, "stepTrack");
        assert_eq!(step.kind, "function");
        assert_eq!(step.parent.as_deref(), Some("MusicWindow"));
        assert_eq!(step.start_line, 3);
        assert_eq!(step.end_line, 5);
        assert_eq!(find(&symbols, "update").kind, "function");
        assert_eq!(find(&symbols, "load").kind, "function");
        // 局部普通变量仍不是符号。
        assert!(!names(&symbols).contains(&"cache".to_string()));
        // ReadSymbol 必须能直接取到组件内的箭头函数，而不是报 not found。
        let hits = read_symbol(&path, "stepTrack").expect("read nested handler");
        assert_eq!(hits.len(), 1);
        assert!(hits[0].1.starts_with("3\tconst stepTrack"));
        assert!(hits[0].1.contains("update(delta);"));
    }

    #[test]
    fn javascript_extracts_functions_classes_and_consts() {
        let dir = TempDir::new("js");
        let path = dir.write(
            "app.js",
            "function greet(name) {\n\
                 return `hi ${name}`;\n\
             }\n\
             class Box {\n\
                 open() { return true; }\n\
             }\n\
             const double = (x) => x * 2;\n\
             const VERSION = '1';\n",
        );
        let symbols = outline_file(&path).expect("outline js");
        assert_eq!(find(&symbols, "greet").kind, "function");
        assert_eq!(find(&symbols, "Box").kind, "class");
        assert_eq!(find(&symbols, "open").kind, "method");
        assert_eq!(find(&symbols, "double").kind, "function");
        assert_eq!(find(&symbols, "VERSION").kind, "const");
        // 局部变量不是符号。
        assert!(!names(&symbols).contains(&"name".to_string()));
    }

    #[test]
    fn python_extracts_classes_methods_and_functions() {
        let dir = TempDir::new("py");
        let path = dir.write(
            "app.py",
            r#"class Store:
    def __init__(self):
        self.items = []

    def add(self, item):
        self.items.append(item)

    @staticmethod
    def make():
        return Store()

def main(argv):
    return 0
"#,
        );
        let symbols = outline_file(&path).expect("outline python");
        assert_eq!(find(&symbols, "Store").kind, "class");
        assert_eq!(find(&symbols, "__init__").kind, "method");
        assert_eq!(find(&symbols, "__init__").parent.as_deref(), Some("Store"));
        assert_eq!(find(&symbols, "add").kind, "method");
        // 装饰器不能遮住外层 class：`@staticmethod def make` 仍是 Store 的方法。
        assert_eq!(find(&symbols, "make").kind, "method");
        assert_eq!(find(&symbols, "make").parent.as_deref(), Some("Store"));
        assert_eq!(find(&symbols, "main").kind, "function");
    }

    #[test]
    fn go_extracts_types_methods_and_consts() {
        let dir = TempDir::new("go");
        let path = dir.write(
            "main.go",
            "package main\n\
             type Store struct { items []string }\n\
             type Reader interface { Read() error }\n\
             type ID int\n\
             const Max = 10\n\
             func New() *Store { return &Store{} }\n\
             func (s *Store) Add(item string) { s.items = append(s.items, item) }\n",
        );
        let symbols = outline_file(&path).expect("outline go");
        assert_eq!(find(&symbols, "Store").kind, "struct");
        assert_eq!(find(&symbols, "Reader").kind, "interface");
        assert_eq!(find(&symbols, "ID").kind, "type");
        assert_eq!(find(&symbols, "Max").kind, "const");
        assert_eq!(find(&symbols, "New").kind, "function");
        assert_eq!(find(&symbols, "Add").kind, "method");
    }

    #[test]
    fn c_extracts_functions_structs_enums_typedefs_and_macros() {
        let dir = TempDir::new("c");
        let path = dir.write(
            "lib.c",
            "#define MAX 10\n\
             struct Point { int x; int y; };\n\
             enum Color { RED, GREEN };\n\
             typedef struct { int z; } Alias;\n\
             int add(int a, int b) {\n\
                 return a + b;\n\
             }\n\
             int sub(int a, int b);\n",
        );
        let symbols = outline_file(&path).expect("outline c");
        assert_eq!(find(&symbols, "MAX").kind, "const");
        assert_eq!(find(&symbols, "Point").kind, "struct");
        assert_eq!(find(&symbols, "Color").kind, "enum");
        assert_eq!(find(&symbols, "Alias").kind, "type");
        assert_eq!(find(&symbols, "add").kind, "function");
        assert_eq!(find(&symbols, "add").start_line, 5);
        assert_eq!(find(&symbols, "sub").kind, "function");
    }

    #[test]
    fn read_symbol_returns_exact_numbered_slice() {
        let dir = TempDir::new("read");
        let path = dir.write(
            "lib.rs",
            "fn alpha() {\n\
                 let x = 1;\n\
                 let _ = x;\n\
             }\n\
             \n\
             pub fn Beta() {\n\
                 println!(\"beta\");\n\
             }\n",
        );
        let hits = read_symbol(&path, "alpha").expect("read alpha");
        assert_eq!(hits.len(), 1);
        let (symbol, body) = &hits[0];
        assert_eq!(symbol.start_line, 1);
        assert_eq!(symbol.end_line, 4);
        assert!(body.starts_with("1\tfn alpha() {"));
        assert!(body.contains("2\tlet x = 1;"));
        assert!(!body.contains("Beta"));

        // 大小写不敏感的第二档。
        let hits = read_symbol(&path, "beta").expect("read beta");
        assert_eq!(hits[0].0.name, "Beta");

        // 不存在时返回可读错误。
        let err = read_symbol(&path, "nope").unwrap_err();
        assert!(err.contains("not found"));
    }

    #[test]
    fn read_symbol_matches_parent_qualified_suffix() {
        let dir = TempDir::new("read_parent");
        let path = dir.write(
            "lib.rs",
            "struct Store;\n\
             impl Store {\n\
                 fn add(&self) {\n\
                     let _ = 1;\n\
                 }\n\
             }\n",
        );
        let hits = read_symbol(&path, "Store::add").expect("qualified read");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0.parent.as_deref(), Some("Store"));
        assert!(hits[0].1.contains("fn add"));
    }

    #[test]
    fn find_symbol_ranks_exact_then_prefix_then_substring() {
        let dir = TempDir::new("find");
        dir.write(
            "src/a.rs",
            "fn target() {}\n\
             fn target_helper() {}\n\
             fn my_target() {}\n",
        );
        dir.write("src/b.ts", "export function Target() {}\n");

        let hits = find_symbol(&dir.path, "target", None, 25).expect("find target");
        let found: Vec<(String, String)> = hits
            .iter()
            .map(|s| (s.name.clone(), s.kind.clone()))
            .collect();
        assert_eq!(found[0], ("target".to_string(), "function".to_string()));
        assert_eq!(found[1].0, "Target", "大小写不敏感的精确匹配排在前缀之前");
        let names: Vec<&str> = hits.iter().map(|s| s.name.as_str()).collect();
        let exact_pos = names.iter().position(|n| *n == "target").unwrap();
        let prefix_pos = names.iter().position(|n| *n == "target_helper").unwrap();
        let substr_pos = names.iter().position(|n| *n == "my_target").unwrap();
        assert!(exact_pos < prefix_pos && prefix_pos < substr_pos);

        // limit 生效。
        let limited = find_symbol(&dir.path, "target", None, 1).expect("limit");
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].name, "target");

        // scope 指向单个文件。
        let scoped = find_symbol(&dir.path, "target", Some(Path::new("src/a.rs")), 25)
            .expect("scoped find");
        assert!(scoped.iter().all(|s| s.file.ends_with("a.rs")));
        assert_eq!(scoped.len(), 3);
    }

    #[test]
    fn index_directory_skips_heavy_dirs_and_large_files() {
        let dir = TempDir::new("walk");
        dir.write("src/ok.rs", "pub fn ok() {}\n");
        dir.write("node_modules/dep.rs", "pub fn in_node_modules() {}\n");
        dir.write("target/debug/gen.rs", "pub fn in_target() {}\n");
        dir.write("dist/bundle.js", "function in_dist() {}\n");
        dir.write(".git/hooks/x.py", "def in_git():\n    pass\n");
        // 工具链 / 参考副本 / 发布产物：代码索引额外跳过（不污染全局文件搜索）。
        dir.write("mingw64/include/x.h", "int in_mingw(void);\n");
        dir.write("_reference/core/x.ts", "export function in_reference() {}\n");
        dir.write("release/app.js", "function in_release() {}\n");
        // > 1 MB 的文件必须跳过。
        let mut huge = String::from("pub fn huge() {}\n");
        huge.push_str(&"// padding\n".repeat(120_000));
        let huge_path = dir.write("src/huge.rs", &huge);
        assert!(std::fs::metadata(&huge_path).unwrap().len() > MAX_FILE_BYTES);

        let (symbols, stats) = index_directory(&dir.path);
        let names = names(&symbols);
        assert!(names.contains(&"ok".to_string()));
        assert!(!names.contains(&"in_node_modules".to_string()));
        assert!(!names.contains(&"in_target".to_string()));
        assert!(!names.contains(&"in_dist".to_string()));
        assert!(!names.contains(&"in_git".to_string()));
        assert!(!names.contains(&"in_mingw".to_string()));
        assert!(!names.contains(&"in_reference".to_string()));
        assert!(!names.contains(&"in_release".to_string()));
        assert!(!names.contains(&"huge".to_string()));

        assert_eq!(stats.files_parsed, 1);
        assert!(stats.files_skipped >= 1);
        assert_eq!(stats.symbols_extracted, 1);
        assert!(stats.parse_p95_ms_per_file >= 0.0);
        assert!(stats.index_heap_estimate_kb > 0);
    }

    #[test]
    fn outline_cache_returns_after_file_is_unchanged() {
        let dir = TempDir::new("cache");
        let path = dir.write("a.rs", "fn one() {}\n");
        let first = outline_file(&path).expect("first");
        let second = outline_file(&path).expect("second");
        assert_eq!(first, second);
        // 写入不同大小 + 不同 mtime 后必须失效重读。
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&path, "fn one() {}\nfn two() {}\n").unwrap();
        let third = outline_file(&path).expect("third");
        assert_eq!(names(&third), vec!["one", "two"]);
    }

    #[test]
    fn unsupported_and_oversized_files_error_cleanly() {
        let dir = TempDir::new("err");
        let txt = dir.write("notes.txt", "hello");
        assert!(outline_file(&txt).unwrap_err().contains("unsupported"));
        let mut huge = String::from("fn huge() {}\n");
        huge.push_str(&"// pad\n".repeat(200_000));
        let huge_path = dir.write("huge.rs", &huge);
        assert!(outline_file(&huge_path).unwrap_err().contains("larger than"));
    }
}
