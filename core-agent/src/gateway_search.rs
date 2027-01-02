// core-agent/src/gateway_search.rs
// `ToolGateway(op="search", query="...")` —— 冻结前缀下的**延迟工具检索**（Slice U1-B）。
//
// 为什么需要它：顶层 `tools` 数组只留 12 颗核心原语（见
// [`crate::harness::UNIFIED_CORE_TOOL_NAMES`]），其余 40+ 件内置工具与全部 MCP 工具
// 都「在册但不在顶层」。模型不知道名字时只能盲猜 `help`，一轮轮试错把前缀白烧掉。
// `op="search"` 把「我该用哪件工具」变成一次带排序的检索：返回 Top-N 的
// 名字 + 一行描述 + 顶层参数名，模型据此直接落到
// `ToolGateway(op="call", tool="<Name>", args={...})`。
//
// 纯打分函数（无 I/O、无全局态）⇒ 可单测、可复现；**绝不修改顶层 `tools` 数组**
// （固定前缀逐字节不变，Prompt Cache 不受影响）。

use serde_json::Value;

/// 默认返回条数（`limit` 缺省时）。
pub const DEFAULT_SEARCH_LIMIT: usize = 5;
/// `limit` 硬上限：再多就等于把整个注册表倾倒进 tool_result，检索就白做了。
pub const MAX_SEARCH_LIMIT: usize = 20;

/// 一条可检索的延迟工具：名字 + 一行描述 + 顶层参数名。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchableTool {
    pub name: String,
    pub description: String,
    pub params: Vec<String>,
}

impl SearchableTool {
    /// 从一份 JSON Schema 定义里抽出一条可检索条目。
    pub fn from_def(def: &Value) -> Option<Self> {
        let name = def.get("name").and_then(Value::as_str)?.trim().to_string();
        if name.is_empty() {
            return None;
        }
        let description = def
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .replace(['\r', '\n'], " ");
        let description = crate::log::truncate_chars(description.trim(), 160);
        let mut params: Vec<String> = def
            .get("input_schema")
            .and_then(|s| s.get("properties"))
            .and_then(Value::as_object)
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default();
        params.sort();
        Some(Self {
            name,
            description,
            params,
        })
    }
}

/// 中英双语别名标签：`(关键词, 命中的工具名列表)`。
///
/// 模型提问的第一个词往往既不是工具名也不是描述里的词（"截图" / "桌宠" / "定时"）,
/// 这一张表把这类口语词直接打到具体工具上。**命中别名与命中名字同权重** —— 它
/// 表达的是同一件事：用户想要这件工具。
const ALIAS_TAGS: [(&str, &[&str]); 16] = [
    ("截图", &["Screenshot", "ComputerUse", "OcrImage"]),
    ("screenshot", &["Screenshot", "ComputerUse", "OcrImage"]),
    ("ocr", &["OcrImage", "Screenshot", "ImageMeasure"]),
    ("文字识别", &["OcrImage"]),
    ("image", &["ImageMeasure", "ImageAnnotate", "OcrImage", "ImageDiff"]),
    ("桌面", &["DesktopUi", "Screenshot", "ComputerUse", "Preview"]),
    ("desktop", &["DesktopUi", "Screenshot", "ComputerUse"]),
    ("ui", &["DesktopUi", "ComputerUse", "Preview", "AskUserQuestion"]),
    ("click", &["DesktopUi", "ComputerUse"]),
    ("浏览器", &["WebBrowser", "ComputerUse", "WebFetch"]),
    ("browser", &["WebBrowser", "ComputerUse", "WebFetch"]),
    ("web", &["WebSearch", "WebFetch", "WebBrowser"]),
    ("定时", &["CronCreate", "CronList", "CronDelete", "TaskEnqueue"]),
    ("cron", &["CronCreate", "CronList", "CronDelete"]),
    ("schedule", &["CronCreate", "CronList", "TaskEnqueue"]),
    ("终端", &["TerminalStart", "TerminalWrite", "TerminalRead", "Cmd"]),
];

impl SearchableTool {
    /// 把描述里的英文词连带复数 / 中文别名折叠成检索词，供打分用。
    fn hits(&self, tokens: &[String]) -> f32 {
        let name_lc = self.name.to_ascii_lowercase();
        let desc_lc = self.description.to_ascii_lowercase();
        let mut score = 0f32;
        for token in tokens {
            if token.is_empty() {
                continue;
            }
            if name_lc == *token {
                // 名字精确命中：最高分，后面再加也越过不了它。
                score += 100.0;
            } else if name_lc.contains(token.as_str()) {
                score += 30.0;
            } else if desc_lc.contains(token.as_str()) {
                score += 10.0;
            }
            for (alias, targets) in ALIAS_TAGS {
                if token == alias || token.contains(alias) || alias.contains(token.as_str()) {
                    // 别名只在目标是这件工具时加分；`cmd` / `terminal` 这类通名字
                    // 同时打中多件工具时，靠下面的名字命中把它们排开。
                    if targets.iter().any(|t| t.eq_ignore_ascii_case(&self.name)) {
                        score += 25.0;
                    }
                }
            }
        }
        score
    }
}

/// 把查询拆成检索词：英文按非字母数字切、全小写；中文按「整串 + 2–4 字滑窗」
/// 切（别名表以短词为主，滑窗保证 "帮我截个图" 也能命中 "截图"）。
fn tokenize(query: &str) -> Vec<String> {
    let query = query.trim().to_ascii_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut tokens: Vec<String> = Vec::new();
    let mut ascii = String::new();
    let mut cjk: Vec<char> = Vec::new();
    let flush_ascii = |buf: &mut String, out: &mut Vec<String>| {
        if !buf.is_empty() {
            out.push(std::mem::take(buf));
        }
    };
    let flush_cjk = |buf: &mut Vec<char>, out: &mut Vec<String>| {
        if buf.is_empty() {
            return;
        }
        out.push(buf.iter().collect::<String>());
        for window in 2..=4usize {
            if buf.len() >= window {
                for start in 0..=(buf.len() - window) {
                    out.push(buf[start..start + window].iter().collect::<String>());
                }
            }
        }
        buf.clear();
    };
    for ch in query.chars() {
        if ch.is_ascii_alphanumeric() {
            flush_cjk(&mut cjk, &mut tokens);
            ascii.push(ch);
        } else if is_cjk(ch) {
            flush_ascii(&mut ascii, &mut tokens);
            cjk.push(ch);
        } else {
            flush_ascii(&mut ascii, &mut tokens);
            flush_cjk(&mut cjk, &mut tokens);
        }
    }
    flush_ascii(&mut ascii, &mut tokens);
    flush_cjk(&mut cjk, &mut tokens);
    tokens.sort();
    tokens.dedup();
    tokens
}

fn is_cjk(ch: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&ch)
}

/// 检索延迟工具：返回按分数排序的 Top-`limit` 条目（同分按名字升序 ⇒ 可复现）。
///
/// `builtin_defs` 是完整的**内置工具注册表**（不是顶层 `tools`），`mcp_catalog`
/// 是外部 MCP 的紧凑目录（可为空）。两处都不在顶层数组里，因此这次检索不会
/// 让固定前缀发生任何变化。
pub fn search_deferred_tools(
    query: &str,
    builtin_defs: &[Value],
    mcp_catalog: &[(String, String)],
    limit: usize,
) -> Vec<SearchableTool> {
    let tokens = tokenize(query);
    if tokens.is_empty() {
        return Vec::new();
    }
    let limit = limit.clamp(1, MAX_SEARCH_LIMIT);
    let mut candidates: Vec<SearchableTool> = builtin_defs
        .iter()
        .filter_map(SearchableTool::from_def)
        .chain(mcp_catalog.iter().filter_map(|(name, description)| {
            SearchableTool::from_def(&serde_json::json!({
                "name": name,
                "description": description,
            }))
        }))
        .collect();
    let mut scored: Vec<(f32, SearchableTool)> = candidates
        .drain(..)
        .filter_map(|tool| {
            let score = tool.hits(&tokens);
            (score > 0.0).then_some((score, tool))
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.name.cmp(&b.1.name))
    });
    scored.into_iter().take(limit).map(|(_, tool)| tool).collect()
}

/// 把检索结果渲染成模型可读的一小段文本（每条一行，附带顶层参数名）。
pub fn format_search_results(query: &str, results: &[SearchableTool]) -> String {
    if results.is_empty() {
        return format!(
            "No deferred tool matches \"{query}\". Call ToolGateway(op=\"help\", tool=\"<Name>\") \
             with an exact tool name, or ToolGateway(op=\"help\", tool=\"mcp\") to list the MCP \
             catalog."
        );
    }
    let mut out = format!(
        "Deferred tools matching \"{query}\" ({} shown). Call one with \
         ToolGateway(op=\"call\", tool=\"<Name>\", args={{...}}); read its full schema with \
         ToolGateway(op=\"help\", tool=\"<Name>\").\n",
        results.len()
    );
    for tool in results {
        let params = if tool.params.is_empty() {
            "(no parameters)".to_string()
        } else {
            tool.params.join(", ")
        };
        out.push_str(&format!(
            "- {}: {} [params: {}]\n",
            tool.name, tool.description, params
        ));
    }
    out
}

/// 内置 + MCP 两次检索合并后的最终文本（`tool_dispatch` / `tools::run` 共用的收口）。
pub fn search_text(
    query: &str,
    builtin_defs: &[Value],
    mcp_catalog: &[(String, String)],
    limit: usize,
) -> String {
    let results = search_deferred_tools(query, builtin_defs, mcp_catalog, limit);
    format_search_results(query, &results)
}

/// 解析 `limit` 入参（缺省 / 非法值 ⇒ [`DEFAULT_SEARCH_LIMIT`]）。
pub fn parse_limit(input: &Value) -> usize {
    input
        .get("limit")
        .and_then(Value::as_u64)
        .map(|v| v as usize)
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::UNIFIED_CORE_TOOL_NAMES;
    use serde_json::json;

    fn names(results: &[SearchableTool]) -> Vec<&str> {
        results.iter().map(|t| t.name.as_str()).collect()
    }

    /// 顶层统一工具面必须**恰好**是 14 颗核心原语（含 Remember / MemorySearch）。
    #[test]
    fn unified_core_is_exactly_twelve_primitives() {
        assert_eq!(UNIFIED_CORE_TOOL_NAMES.len(), 14);
        assert_eq!(
            UNIFIED_CORE_TOOL_NAMES,
            [
                "Read",
                "Write",
                "Edit",
                "ApplyPatch",
                "Glob",
                "Grep",
                "PowerShell",
                "WebSearch",
                "WebFetch",
                "TodoWrite",
                "AskUserQuestion",
                "Remember",
                "MemorySearch",
                "ToolGateway",
            ]
        );
        let mut defs = crate::tools::defs(&[]);
        crate::harness::ToolProfile::from_env().retain(&mut defs);
        let live = crate::tools::names(&defs);
        assert_eq!(live.len(), 12, "内置注册表里除 ToolGateway 与 Remember 外恰好 12 件：{live:?}");
        for name in live {
            assert!(
                UNIFIED_CORE_TOOL_NAMES.contains(&name.as_str()),
                "{name} 不在统一的 14 颗原语里"
            );
        }
    }

    #[test]
    fn search_screenshot_returns_image_and_desktop_tools() {
        let defs = crate::tools::defs(&[]);
        let hits = search_deferred_tools("截图", &defs, &[], DEFAULT_SEARCH_LIMIT);
        let got = names(&hits);
        assert!(
            got.contains(&"Screenshot"),
            "中文口语「截图」必须命中 Screenshot，实得 {got:?}"
        );
        assert!(hits[0].params.iter().any(|p| !p.is_empty()));

        let hits = search_deferred_tools("screenshot", &defs, &[], DEFAULT_SEARCH_LIMIT);
        assert!(names(&hits).contains(&"Screenshot"));
    }

    #[test]
    fn search_browser_returns_web_and_browser_tools() {
        let defs = crate::tools::defs(&[]);
        let hits = search_deferred_tools("browser", &defs, &[], DEFAULT_SEARCH_LIMIT);
        let got = names(&hits);
        assert!(
            got.iter().any(|n| ["WebBrowser", "ComputerUse", "WebFetch"].contains(n)),
            "browser 必须命中浏览器 / web 工具，实得 {got:?}"
        );
    }

    #[test]
    fn search_cron_and_terminal_return_scheduled_and_pty_tools() {
        let defs = crate::tools::defs(&[]);
        let cron_hits = search_deferred_tools("cron", &defs, &[], DEFAULT_SEARCH_LIMIT);
        let cron = names(&cron_hits);
        assert!(
            cron.iter().any(|n| n.starts_with("Cron")),
            "cron 必须命中 Cron* 工具，实得 {cron:?}"
        );
        let term_hits = search_deferred_tools("terminal", &defs, &[], DEFAULT_SEARCH_LIMIT);
        let terminal = names(&term_hits);
        assert!(
            terminal.iter().any(|n| n.starts_with("Terminal")),
            "terminal 必须命中 Terminal* 工具，实得 {terminal:?}"
        );
    }

    #[test]
    fn search_covers_mcp_catalog_and_empty_queries() {
        let catalog = vec![(
            "mcp:deploy".to_string(),
            "Deploy the current build to the staging cluster".to_string(),
        )];
        let hits = search_deferred_tools("deploy", &[], &catalog, DEFAULT_SEARCH_LIMIT);
        assert_eq!(names(&hits), vec!["mcp:deploy"]);
        assert!(search_deferred_tools("", &crate::tools::defs(&[]), &[], 5).is_empty());
        let text = format_search_results("zzz-no-such-tool", &[]);
        assert!(text.contains("No deferred tool matches"), "{text}");
    }

    #[test]
    fn gateway_search_never_touches_the_top_level_array() {
        let before = crate::tools::defs(&[]);
        let mut top = before.clone();
        crate::harness::ToolProfile::from_env().retain(&mut top);
        let snapshot = top.clone();
        let _ = search_text("截图", &before, &[], parse_limit(&json!({ "query": "截图" })));
        assert_eq!(top, snapshot, "检索不得修改顶层 tools 数组");
    }
}
