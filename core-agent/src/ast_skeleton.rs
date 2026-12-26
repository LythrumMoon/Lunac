// core-agent/src/ast_skeleton.rs
// Batch V4-2: lightweight zero-dependency code skeleton extractor for
// Rust / TS / JS / Python / Go / C.  A fast line/brace/indent scanner keeps
// Read millisecond-fast while exposing exact 1-based symbol ranges.
use std::fs;
use std::path::Path;
pub(crate) const SKELETON_LINE_THRESHOLD: usize = 500;
pub(crate) const SKELETON_HEADER_LINES: usize = 40;
pub(crate) const SYMBOL_CONTEXT_LINES: usize = 5;
const MAX_SIGNATURE_CHARS: usize = 160;
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SkeletonSymbol {
    pub name: String, pub kind: String, pub start_line: usize, pub end_line: usize, pub signature: String,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang { Rust, TsJs, Python, Go, C }
impl Lang {
    fn from_ext(ext: &str) -> Option<Self> {
        match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "tsx" | "js" | "jsx" => Some(Self::TsJs),
            "py" => Some(Self::Python),
            "go" => Some(Self::Go),
            "c" | "cpp" | "h" | "hpp" => Some(Self::C),
            _ => None,
        }
    }
}
pub(crate) fn is_code_ext(ext: &str) -> bool {
    Lang::from_ext(ext).is_some()
}
pub(crate) fn is_code_path(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).map(is_code_ext).unwrap_or(false)
}
fn rust_char(chars: &[char], i: usize) -> bool {
    chars.get(i + 1).copied() == Some('\\')
        || (chars.get(i + 2).copied() == Some('\'')
            && chars.get(i + 1).map(|c| *c != '\n').unwrap_or(false))
}
/// Mask comments and string literals to spaces while preserving newlines.
pub(crate) fn mask_code(text: &str, ext: &str) -> String {
    let lang = Lang::from_ext(ext).unwrap_or(Lang::TsJs);
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let (mut i, mut line_comment, mut block, mut quote) = (0usize, false, 0usize, None::<(char, usize)>);
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if line_comment {
            line_comment = c != '\n';
            out.push(if c == '\n' { '\n' } else { ' ' });
            i += 1;
            continue;
        }
        if block > 0 {
            if c == '/' && next == Some('*') { block += 1; out.push_str("  "); i += 2; }
            else if c == '*' && next == Some('/') { block -= 1; out.push_str("  "); i += 2; }
            else { out.push(if c == '\n' { '\n' } else { ' ' }); i += 1; }
            continue;
        }
        if let Some((delim, repeats)) = quote {
            if c == '\\' && repeats == 1 && i + 1 < chars.len() {
                out.push(' ');
                out.push(if chars[i + 1] == '\n' { '\n' } else { ' ' });
                i += 2;
                continue;
            }
            let mut hit = true;
            for k in 0..repeats {
                if chars.get(i + k).copied() != Some(delim) { hit = false; break; }
            }
            if hit { for _ in 0..repeats { out.push(' '); } i += repeats; quote = None; }
            else { out.push(if c == '\n' { '\n' } else { ' ' }); i += 1; }
            continue;
        }
        let slash_comment = lang != Lang::C && c == '/' && next == Some('/');
        if (lang == Lang::Python && c == '#') || slash_comment {
            line_comment = true;
            if c == '/' { out.push_str("  "); i += 2; } else { out.push(' '); i += 1; }
            continue;
        }
        if c == '/' && next == Some('*') && lang != Lang::Python {
            block = 1; out.push_str("  "); i += 2; continue;
        }
        if c == '"' || c == '\'' || (c == '`' && lang == Lang::TsJs) {
            if lang == Lang::Rust && c == '\'' && !rust_char(&chars, i) {
                out.push(c); i += 1; continue;
            }
            let triple = lang == Lang::Python && matches!(c, '"' | '\'') && chars.get(i + 1).copied() == Some(c) && chars.get(i + 2).copied() == Some(c);
            out.push(' ');
            quote = Some((c, if triple { 3 } else { 1 }));
            i += if triple { 3 } else { 1 };
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}
fn is_ident(c: char) -> bool { c == '_' || c.is_alphanumeric() }
fn take_ident(s: &str) -> Option<String> {
    let out: String = s.chars().take_while(|c| is_ident(*c)).collect();
    (!out.is_empty()).then_some(out)
}
fn starts_kw(s: &str, kw: &str) -> bool {
    s.strip_prefix(kw)
        .map(|rest| rest.is_empty() || !is_ident(rest.chars().next().unwrap()))
        .unwrap_or(false)
}
fn after_kw<'a>(s: &'a str, kw: &str) -> &'a str { s[kw.len()..].trim_start() }
fn strip_words<'a>(mut s: &'a str, words: &[&str]) -> &'a str {
    loop {
        let mut hit = false;
        for w in words {
            if starts_kw(s, w) { s = after_kw(s, w); hit = true; break; }
        }
        if !hit { return s; }
    }
}
fn parse_rust(mut s: &str) -> Option<(String, String)> {
    s = s.trim();
    while starts_kw(s, "pub") {
        s = after_kw(s, "pub");
        if s.starts_with('(') {
            if let Some(end) = s.find(')') { s = s[end + 1..].trim_start(); }
        }
    }
    loop {
        let before = s;
        s = strip_words(s, &["async", "unsafe", "default", "extern", "auto"]);
        if starts_kw(s, "const") && starts_kw(after_kw(s, "const"), "fn") {
            s = after_kw(s, "const");
        }
        if s == before { break; }
    }
    let kws = [("fn", "function"), ("struct", "struct"), ("enum", "enum"), ("trait", "trait"), ("union", "union"), ("type", "type"), ("const", "const"), ("static", "static"), ("mod", "module")];
    for (kw, kind) in kws {
        if starts_kw(s, kw) { return take_ident(after_kw(s, kw)).map(|n| (kind.to_string(), n)); }
    }
    if s.starts_with("macro_rules!") {
        return take_ident(s["macro_rules!".len()..].trim_start()).map(|n| ("macro".to_string(), n));
    }
    if starts_kw(s, "impl") {
        let mut rest = after_kw(s, "impl");
        if rest.starts_with('<') {
            let mut depth = 0i32;
            for (idx, c) in rest.char_indices() {
                if c == '<' { depth += 1; }
                else if c == '>' { depth -= 1; if depth == 0 { rest = rest[idx + 1..].trim_start(); break; } }
            }
        }
        if let Some(pos) = rest.find(" for ") { rest = rest[pos + 5..].trim_start(); }
        if let Some(pos) = rest.find(" where ") { rest = &rest[..pos]; }
        let rest = rest.trim_start_matches('&').trim_start_matches("mut ").trim_start();
        return take_ident(rest).map(|n| ("impl".to_string(), n));
    }
    None
}
fn parse_ts_js(s: &str) -> Option<(String, String)> {
    let words = ["export", "default", "declare", "abstract", "async", "public", "private", "protected", "static", "readonly", "override"];
    let s = strip_words(s.trim(), &words);
    let kws = [("function", "function"), ("class", "class"), ("interface", "interface"), ("type", "type"), ("enum", "enum"), ("namespace", "module"), ("module", "module"), ("const", "const"), ("let", "variable"), ("var", "variable")];
    for (kw, kind) in kws {
        if !starts_kw(s, kw) { continue; }
        let mut rest = after_kw(s, kw);
        if kw == "function" { rest = rest.trim_start_matches('*').trim_start(); }
        if rest.starts_with('{') || rest.starts_with('[') { return None; }
        let name = take_ident(rest)?;
        if matches!(name.as_str(), "if" | "for" | "while" | "switch" | "return") { return None; }
        return Some((kind.to_string(), name));
    }
    None
}
fn parse_python(s: &str) -> Option<(String, String)> {
    let mut rest = s.trim();
    if let Some(r) = rest.strip_prefix("async ") { rest = r.trim_start(); }
    if let Some(r) = rest.strip_prefix("def ") {
        return take_ident(r.trim_start()).map(|n| ("function".to_string(), n));
    }
    rest.strip_prefix("class ")
        .and_then(|r| take_ident(r.trim_start()))
        .map(|n| ("class".to_string(), n))
}
fn parse_go(s: &str) -> Option<(String, String)> {
    let s = s.trim();
    if starts_kw(s, "func") {
        let mut rest = after_kw(s, "func");
        let mut kind = "function";
        if rest.starts_with('(') {
            let mut depth = 0i32;
            for (idx, c) in rest.char_indices() {
                if c == '(' { depth += 1; }
                else if c == ')' { depth -= 1; if depth == 0 { rest = rest[idx + 1..].trim_start(); break; } }
            }
            kind = "method";
        }
        return take_ident(rest).map(|n| (kind.to_string(), n));
    }
    for kw in ["type", "var", "const"] {
        if !starts_kw(s, kw) { continue; }
        let rest = after_kw(s, kw);
        if rest.starts_with('(') { return None; }
        let name = take_ident(rest)?;
        let kind = if kw == "type" {
            if rest.contains("struct") { "struct" }
            else if rest.contains("interface") { "interface" }
            else { "type" }
        } else { kw };
        return Some((kind.to_string(), name));
    }
    None
}
fn parse_c(s: &str) -> Option<(String, String)> {
    let s = s.trim();
    if s.starts_with('#') { return None; }
    let rest = if starts_kw(s, "typedef") { after_kw(s, "typedef") } else { s };
    for (kw, kind) in [("struct", "struct"), ("union", "struct"), ("enum", "enum"), ("class", "class")] {
        if starts_kw(rest, kw) {
            let after = after_kw(rest, kw);
            if after.starts_with('{') { return None; }
            if let Some(name) = take_ident(after) { return Some((kind.to_string(), name)); }
        }
    }
    let open = rest.find('(')?;
    if rest.find('=').map(|eq| eq < open).unwrap_or(false) { return None; }
    let (before, bytes) = (&rest[..open], rest[..open].as_bytes());
    let (mut end, mut start) = (before.len(), before.len());
    while end > 0 && !is_ident(bytes[end - 1] as char) { end -= 1; }
    while start > 0 && is_ident(bytes[start - 1] as char) { start -= 1; }
    let name = &before[start..end];
    let bad = name.is_empty() || matches!(name, "if" | "for" | "while" | "switch" | "return" | "sizeof" | "catch" | "defined");
    if bad { return None; }
    Some(("function".to_string(), name.to_string()))
}
fn parse_line(lang: Lang, t: &str) -> Option<(String, String)> {
    match lang { Lang::Rust => parse_rust(t), Lang::TsJs => parse_ts_js(t), Lang::Python => parse_python(t), Lang::Go => parse_go(t), Lang::C => parse_c(t) }
}
fn body_end(lines: &[&str], start: usize) -> usize {
    let (mut seen, mut depth) = (false, 0i32);
    for (idx, line) in lines.iter().enumerate().skip(start) {
        for c in line.chars() {
            if c == '{' { seen = true; depth += 1; }
            else if c == '}' && seen { depth -= 1; if depth == 0 { return idx + 1; } }
            else if c == ';' && !seen { return idx + 1; }
        }
    }
    lines.len().max(start + 1)
}
fn indent_of(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ' || *c == '\t').map(|c| if c == '\t' { 4 } else { 1 }).sum()
}
fn python_end(lines: &[&str], start: usize) -> usize {
    let (base, mut end) = (indent_of(lines[start]), start + 1);
    for (idx, line) in lines.iter().enumerate().skip(start + 1) {
        if line.trim().is_empty() { continue; }
        if indent_of(line) <= base { break; }
        end = idx + 1;
    }
    end
}
fn line_depths(masked: &str) -> Vec<usize> {
    let (mut out, mut depth) = (Vec::new(), 0usize);
    for line in masked.lines() {
        out.push(depth);
        for c in line.chars() { match c { '{' => depth += 1, '}' => depth = depth.saturating_sub(1), _ => {} } }
    }
    out
}
pub(crate) fn extract_symbols(text: &str, ext: &str) -> Vec<SkeletonSymbol> {
    let Some(lang) = Lang::from_ext(ext) else { return Vec::new(); };
    let masked = mask_code(text, ext);
    let masked_lines: Vec<&str> = masked.lines().collect();
    let original: Vec<&str> = text.lines().collect();
    let depths = line_depths(&masked);
    let mut symbols: Vec<SkeletonSymbol> = Vec::new();
    for (idx, line) in masked_lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() { continue; }
        if if lang == Lang::Python {
            indent_of(line) != 0
        } else {
            depths.get(idx).copied().unwrap_or(0) != 0
        } { continue; }
        let Some((kind, name)) = parse_line(lang, trimmed) else { continue; };
        let start_line = idx + 1;
        let end_line = if lang == Lang::Python { python_end(&original, idx) } else { body_end(&masked_lines, idx) };
        let sig = original.get(idx).copied().unwrap_or(trimmed).trim();
        let symbol = SkeletonSymbol {
            name, kind, start_line, end_line: end_line.max(start_line),
            signature: sig.chars().take(MAX_SIGNATURE_CHARS).collect(),
        };
        if !symbols.iter().any(|s| s.start_line == symbol.start_line && s.end_line == symbol.end_line
            && s.name == symbol.name && s.kind == symbol.kind)
        {
            symbols.push(symbol);
        }
    }
    symbols.sort_by(|a, b| a.start_line.cmp(&b.start_line).then(a.name.cmp(&b.name)));
    symbols
}
pub(crate) fn find_symbol_range_in_text(text: &str, ext: &str, symbol: &str) -> Option<(usize, usize)> {
    let wanted = symbol.trim().trim_end_matches("()");
    if wanted.is_empty() { return None; }
    let short = wanted.rsplit("::").next().unwrap_or(wanted);
    extract_symbols(text, ext)
        .into_iter()
        .find(|s| s.name == wanted || s.name == short || s.name.eq_ignore_ascii_case(wanted))
        .map(|s| (s.start_line, s.end_line))
}
pub(crate) fn find_symbol_range<P: AsRef<Path>>(path: P, symbol: &str) -> Option<(usize, usize)> {
    let path = path.as_ref();
    let ext = path.extension().and_then(|e| e.to_str())?;
    if !is_code_ext(ext) { return None; }
    let text = String::from_utf8_lossy(&fs::read(path).ok()?).into_owned();
    find_symbol_range_in_text(&text, ext, symbol)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ast_skeleton_extracts_and_finds_symbols() {
        let rust = "pub fn alpha() {\n    let x = 1;\n}\n\npub struct Beta {\n    n: i32,\n}\n\nimpl Beta {\n    fn inner() {}\n}\n";
        let syms = extract_symbols(rust, "rs");
        assert_eq!((syms[0].name.as_str(), syms[0].start_line, syms[0].end_line), ("alpha", 1, 3));
        assert_eq!(syms[1].kind, "struct");
        assert_eq!(find_symbol_range_in_text(rust, "rs", "Beta"), Some((5, 7)));
        assert_eq!(find_symbol_range_in_text(rust, "rs", "missing"), None);
        let ts = "export async function loadThing(a: number) {\n  return a;\n}\nexport interface Config {\n  x: number;\n}\n";
        assert_eq!(find_symbol_range_in_text(ts, "ts", "loadThing"), Some((1, 3)));
        assert_eq!(find_symbol_range_in_text(ts, "ts", "Config"), Some((4, 6)));
        let go = "func main() {\n\tprintln(\"}\")\n}\ntype Item struct {\n\tN int\n}\n";
        assert_eq!(find_symbol_range_in_text(go, "go", "main"), Some((1, 3)));
        assert_eq!(find_symbol_range_in_text(go, "go", "Item"), Some((4, 6)));
        let py = "def solve(x):\n    return x\n\nclass Box:\n    def inner(self):\n        pass\n";
        assert_eq!(find_symbol_range_in_text(py, "py", "Box"), Some((4, 6)));
        let c = "static int add(int a, int b) {\n    return a + b;\n}\nstruct Node {\n    int x;\n};\n";
        assert_eq!(find_symbol_range_in_text(c, "c", "add"), Some((1, 3)));
        assert_eq!(find_symbol_range_in_text(c, "c", "Node"), Some((4, 6)));
    }
}
