//! 改代码后的验证底线：记录本轮修改过 `.rs` / `.ts` / `.tsx` 后，
//! 必须在最后一次写入之后至少成功跑过一次编译 / 类型检查命令。
//! Batch V4-2：落盘后的零阻塞本地语法传感器 + `[post-edit-sensor]` 诊断页脚。

use serde_json::Value;

pub(crate) const POST_EDIT_SENSOR_HEADER: &str = "[post-edit-sensor]";
pub(crate) const POST_EDIT_SENSOR_MAX_LINES: usize = 5;

pub(crate) const VERIFY_REMINDER: &str =
    "[verify-reminder] 本轮修改过工作区 .rs/.ts/.tsx 代码，但自最后一次写入后还没有成功跑过编译或类型检查；请运行一次验证命令（如 cargo check / tsc --noEmit），完成后用 1-2 句简短汇报核验结果即可，无需复述前文主报告。";

#[derive(Debug, Default)]
pub(crate) struct EditVerifyGate {
    needs_verify: bool,
}

impl EditVerifyGate {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 记一次成功落盘的写入；只关心 `.rs` / `.ts` / `.tsx`。
    pub(crate) fn note_write(&mut self, raw_path: &str) {
        if is_tracked_source(raw_path) {
            self.needs_verify = true;
        }
    }

    /// 记一次命令结果：成功的编译 / 类型检查才清除待验证状态。
    pub(crate) fn note_command(&mut self, command: &str, succeeded: bool) {
        if succeeded && is_verify_command(command) {
            self.needs_verify = false;
        }
    }

    pub(crate) fn needs_verify(&self) -> bool {
        self.needs_verify
    }

    pub(crate) fn reminder(&self) -> Option<&'static str> {
        self.needs_verify.then_some(VERIFY_REMINDER)
    }

    /// 已发出一次收尾提醒后避免本轮反复纠缠。
    pub(crate) fn mark_reminded(&mut self) {
        self.needs_verify = false;
    }
}

/// 只跟踪受控工作区里的 `.rs` / `.ts` / `.tsx` 源码，排除 scratch / tmp / temp / cache 等临时目录。
pub(crate) fn is_tracked_source(path: &str) -> bool {
    let normalized = path
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .replace('\\', "/")
        .to_ascii_lowercase();
    if !(normalized.ends_with(".rs")
        || normalized.ends_with(".ts")
        || normalized.ends_with(".tsx"))
    {
        return false;
    }
    const IGNORED_SEGMENTS: &[&str] = &[
        "scratch",
        "tmp",
        "temp",
        "cache",
        ".cache",
        ".gemini",
        "node_modules",
        "target",
    ];
    if normalized.starts_with("/tmp/") || normalized.contains("/appdata/local/temp/") {
        return false;
    }
    for seg in normalized.split('/') {
        if IGNORED_SEGMENTS.contains(&seg) {
            return false;
        }
    }
    true
}

/// 编译 / 类型检查类命令（成功才算验证过）。
pub(crate) fn is_verify_command(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    const MARKERS: &[&str] = &[
        "cargo check",
        "cargo test",
        "cargo build",
        "cargo clippy",
        "cargo rustc",
        "check-backend-gate",
        "tsc",
        "typecheck",
        "type-check",
        "npm run build",
        "npm run check",
        "pnpm build",
        "pnpm check",
        "yarn build",
        "yarn check",
        "vite build",
        "go build",
        "go test",
    ];
    MARKERS.iter().any(|marker| lower.contains(marker))
}

/// 从 shell 输出里判断命令是否成功（`exit code: 0` / `exit=0`）。
/// 没有退出码信息时退回 `!is_error`。
pub(crate) fn command_succeeded(output: &str, is_error: bool) -> bool {
    if is_error {
        return false;
    }
    if let Some(code) = parse_exit_code(output) {
        return code == 0;
    }
    !is_error
}

fn parse_exit_code(output: &str) -> Option<i32> {
    for line in output.lines().take(8) {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("exit code:")
            .or_else(|| trimmed.strip_prefix("exit code ="))
        {
            if let Ok(code) = rest.trim().parse::<i32>() {
                return Some(code);
            }
        }
        if let Some(pos) = trimmed.find(" exit=") {
            let rest = &trimmed[pos + 6..];
            let digits: String = rest
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '-')
                .collect();
            if let Ok(code) = digits.parse::<i32>() {
                return Some(code);
            }
        }
    }
    None
}

// ── Batch V4-2：零字节干净 / 毫秒级落盘后本地传感器 ──────────────────

fn sensor_ext(path: &str) -> String {
    let trimmed = path.trim().trim_matches('"').trim_matches('\'');
    trimmed
        .rsplit(['/', '\\', '.'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn rust_char_start(chars: &[char], i: usize) -> bool {
    chars.get(i + 1).copied() == Some('\\')
        || (chars.get(i + 2).copied() == Some('\'')
            && chars.get(i + 1).map(|c| *c != '\n').unwrap_or(false))
}

fn balance_sensor_errors(text: &str, ext: &str) -> Vec<String> {
    let rust = ext == "rs";
    let jslike = matches!(ext, "ts" | "tsx" | "js" | "jsx");
    let css = ext == "css";
    let allow_line_comment = !css;
    let chars: Vec<char> = text.chars().collect();
    let mut errors = Vec::new();
    let mut stack: Vec<(char, usize)> = Vec::new();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut line_comment = false;
    let mut block_depth = 0usize;
    let mut in_str: Option<(char, usize, bool)> = None;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        let this_line = line;
        if c == '\n' {
            line += 1;
        }
        if line_comment {
            if c == '\n' {
                line_comment = false;
            }
            i += 1;
            continue;
        }
        if block_depth > 0 {
            if c == '/' && next == Some('*') {
                block_depth += 1;
                i += 2;
            } else if c == '*' && next == Some('/') {
                block_depth -= 1;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if let Some((delim, start_line, allow_nl)) = in_str {
            if c == '\\' && i + 1 < chars.len() {
                if chars[i + 1] == '\n' {
                    line += 1;
                }
                i += 2;
                continue;
            }
            if c == delim {
                in_str = None;
                i += 1;
                continue;
            }
            if c == '\n' && !allow_nl {
                errors.push(format!("unclosed string starting at line {start_line}"));
                in_str = None;
            }
            i += 1;
            continue;
        }
        if rust && c == '\'' && !rust_char_start(&chars, i) {
            i += 1;
            continue;
        }
        if allow_line_comment && c == '/' && next == Some('/') {
            line_comment = true;
            i += 2;
            continue;
        }
        if c == '/' && next == Some('*') {
            block_depth = 1;
            i += 2;
            continue;
        }
        if c == '"' || c == '\'' || (c == '`' && jslike) {
            let allow_nl = (rust && c == '"') || (jslike && c == '`');
            in_str = Some((c, this_line, allow_nl));
            i += 1;
            continue;
        }
        match c {
            '(' | '[' | '{' => stack.push((c, this_line)),
            ')' | ']' | '}' => {
                let want = match c {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                match stack.last().copied() {
                    Some((open, _)) if open == want => {
                        stack.pop();
                    }
                    Some((open, _)) => {
                        errors.push(format!(
                            "mismatched '{c}' at line {this_line} (expected closing for '{open}')"
                        ));
                    }
                    None => errors.push(format!("unmatched '{c}' at line {this_line}")),
                }
            }
            _ => {}
        }
        i += 1;
    }
    if let Some((_, start_line, _)) = in_str {
        errors.push(format!("unclosed string starting at line {start_line}"));
    }
    for (open, start_line) in stack.into_iter().rev() {
        errors.push(format!("unclosed '{open}' opened at line {start_line}"));
        if errors.len() >= 8 {
            break;
        }
    }
    errors
}

/// Pure local syntax check for the post-edit sensor. Empty vec = clean.
pub(crate) fn local_sensor_errors(path: &str, text: &str) -> Vec<String> {
    let ext = sensor_ext(path);
    let mut errors = Vec::new();
    let has_bom = text.starts_with('\u{feff}');
    if has_bom {
        errors.push("UTF-8 BOM present (strip it)".to_string());
    }
    if ext == "json" {
        if let Err(err) = serde_json::from_str::<Value>(text) {
            let line = err.line();
            let col = err.column();
            if !(has_bom && line <= 1 && col <= 1) {
                let raw = err.to_string();
                let msg = raw.split(" at line ").next().unwrap_or(&raw).trim();
                errors.push(format!("JSON syntax error at line {line}, column {col}: {msg}"));
            }
        }
        return errors;
    }
    if matches!(ext.as_str(), "rs" | "ts" | "tsx" | "js" | "jsx" | "css") {
        errors.extend(balance_sensor_errors(text, &ext));
    }
    errors
}

/// Render a concise footer (header + at most 4 details = ≤5 lines).
/// Returns `None` when there are zero diagnostics so clean edits add 0 bytes.
pub(crate) fn render_sensor_footer(details: &[String]) -> Option<String> {
    let lines: Vec<&str> = details
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .take(POST_EDIT_SENSOR_MAX_LINES - 1)
        .collect();
    if lines.is_empty() {
        return None;
    }
    let mut out = String::from(POST_EDIT_SENSOR_HEADER);
    for line in lines {
        out.push('\n');
        out.push_str(line);
    }
    Some(out)
}

#[cfg(test)]
pub(crate) fn post_edit_sensor_footer(path: &str, text: &str) -> Option<String> {
    let errors = local_sensor_errors(path, text);
    if errors.is_empty() {
        return None;
    }
    let details: Vec<String> = errors
        .into_iter()
        .map(|e| format!("{path}: {e}"))
        .collect();
    render_sensor_footer(&details)
}

fn push_sensor_target(out: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if !trimmed.is_empty() && !out.iter().any(|p| p == trimmed) {
        out.push(trimmed.to_string());
    }
}

pub(crate) fn post_edit_sensor_targets(name: &str, input: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    match name {
        "Write" | "Edit" => {
            if let Some(p) = input
                .get("file_path")
                .or_else(|| input.get("path"))
                .and_then(Value::as_str)
            {
                push_sensor_target(&mut out, p);
            }
        }
        "ApplyPatch" => {
            if let Some(patch) = input.get("patch").and_then(Value::as_str) {
                if let Ok(parsed) = crate::apply_patch::parse(patch) {
                    for p in parsed.paths() {
                        push_sensor_target(&mut out, &p);
                    }
                }
                if out.is_empty() {
                    for line in patch.lines() {
                        let line = line.trim();
                        if let Some(p) = line
                            .strip_prefix("*** Update File:")
                            .or_else(|| line.strip_prefix("*** Add File:"))
                            .or_else(|| line.strip_prefix("*** Move to:"))
                        {
                            push_sensor_target(&mut out, p);
                        }
                    }
                }
            }
        }
        _ => {}
    }
    out
}

/// Run local checks (+ non-blocking live LSP errors when a client is warm)
/// for every file touched by Edit / ApplyPatch / Write. Clean ⇒ `None`.
pub(crate) fn post_edit_sensor_block(
    ctx: &crate::tools::Ctx,
    name: &str,
    input: &Value,
) -> Option<String> {
    if !matches!(name, "Write" | "Edit" | "ApplyPatch") {
        return None;
    }
    let targets = post_edit_sensor_targets(name, input);
    if targets.is_empty() {
        return None;
    }
    let mut details: Vec<String> = Vec::new();
    for raw in targets.iter().take(6) {
        let path = crate::tools::resolve(ctx, raw);
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        for err in local_sensor_errors(raw, &text) {
            details.push(format!("{raw}: {err}"));
            if details.len() >= POST_EDIT_SENSOR_MAX_LINES - 1 {
                break;
            }
        }
        if details.len() >= POST_EDIT_SENSOR_MAX_LINES - 1 {
            break;
        }
    }
    if details.len() < POST_EDIT_SENSOR_MAX_LINES - 1 {
        if let Some(target) = crate::turn_media::live_diag_target(name, input) {
            if let Some(block) =
                crate::lsp::live_diagnostics_block(ctx, &target, crate::lsp::LIVE_DIAG_BUDGET_MS)
            {
                for line in block.lines() {
                    details.push(line.to_string());
                    if details.len() >= POST_EDIT_SENSOR_MAX_LINES - 1 {
                        break;
                    }
                }
            }
        }
    }
    render_sensor_footer(&details)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_verify_tracks_only_rs_ts_tsx_and_successful_verify_after_write() {
        let mut gate = EditVerifyGate::new();
        gate.note_write("src/main.py");
        assert!(!gate.needs_verify());
        gate.note_write("core-agent/src/lib.rs");
        assert!(gate.needs_verify());
        // 失败 / 非校验命令不清除。
        gate.note_command("cargo check --lib", false);
        assert!(gate.needs_verify());
        gate.note_command("git status", true);
        assert!(gate.needs_verify());
        gate.note_command("cargo check --lib", true);
        assert!(!gate.needs_verify());
        // 验证后再次写入 ⇒ 重新待验证。
        gate.note_write("app/src/App.tsx");
        assert!(gate.needs_verify());
        assert!(gate.reminder().is_some());
        gate.mark_reminded();
        assert!(!gate.needs_verify());
    }

    #[test]
    fn edit_verify_detects_exit_code_success() {
        assert!(command_succeeded("exit code: 0\nok", false));
        assert!(!command_succeeded("exit code: 101\nerror", false));
        assert!(!command_succeeded("exit code: 0", true));
        assert!(command_succeeded("[sandbox: token | mode=workspace-write | exit=0]\nok", false));
    }

    #[test]
    fn edit_verify_json_sensor_validates_strict_json_and_rejects_bom() {
        assert!(local_sensor_errors("config.json", "{\"a\": [1, 2]}").is_empty());
        assert!(post_edit_sensor_footer("ok.json", "{\"a\": 1}").is_none());
        let bad = local_sensor_errors("config.json", "{\"a\": }");
        assert!(
            bad.iter().any(|e| e.contains("JSON syntax error at line 1")),
            "{bad:?}"
        );
        let bom = local_sensor_errors("config.json", "\u{feff}{\"a\": 1}");
        assert!(bom.iter().any(|e| e.contains("UTF-8 BOM")), "{bom:?}");
    }

    #[test]
    fn edit_verify_code_sensor_flags_unbalanced_delimiters_and_strings() {
        assert!(local_sensor_errors("a.rs", "fn ok() {\n    let s = \"}\";\n}\n").is_empty());
        assert!(local_sensor_errors("a.ts", "function ok() { return 1; }").is_empty());
        let brace = local_sensor_errors("a.rs", "fn broken() {\n    let x = 1;\n");
        assert!(brace.iter().any(|e| e.contains("unclosed '{'")), "{brace:?}");
        let string = local_sensor_errors("a.ts", "const s = \"oops;\nconst y = 1;\n");
        assert!(string.iter().any(|e| e.contains("unclosed string")), "{string:?}");
        let bom = local_sensor_errors("a.css", "\u{feff}body { color: red; }");
        assert!(bom.iter().any(|e| e.contains("UTF-8 BOM")), "{bom:?}");
        assert!(local_sensor_errors("a.css", "body { color: red; }").is_empty());
    }

    #[test]
    fn edit_verify_ignores_scratch_and_temp_paths() {
        assert!(!is_tracked_source(r"D:\cc\scratch\muffle-probe\main.rs"));
        assert!(!is_tracked_source(r"C:\Users\demo\AppData\Local\Temp\probe.ts"));
        assert!(!is_tracked_source("/tmp/quick_check.rs"));
        assert!(!is_tracked_source("d:/cc/lunac-master/cache/gen.tsx"));
        assert!(is_tracked_source(r"d:\cc\lunac-master\core-agent\src\lib.rs"));
        assert!(is_tracked_source("app-electron/src/renderer/App.tsx"));
    }

    #[test]
    fn edit_verify_footer_is_compact_and_clean_mode_is_none() {
        assert!(render_sensor_footer(&[]).is_none());
        let details: Vec<String> = (0..10).map(|i| format!("err {i}")).collect();
        let footer = render_sensor_footer(&details).expect("footer");
        assert!(footer.starts_with(POST_EDIT_SENSOR_HEADER));
        assert!(footer.lines().count() <= POST_EDIT_SENSOR_MAX_LINES);
        let targets = post_edit_sensor_targets(
            "ApplyPatch",
            &serde_json::json!({"patch": "*** Begin Patch\n*** Update File: src/a.rs\n@@\n*** End Patch"}),
        );
        assert_eq!(targets, vec!["src/a.rs".to_string()]);
    }
}
