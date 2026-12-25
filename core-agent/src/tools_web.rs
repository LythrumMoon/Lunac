// core-agent/src/tools_web.rs
//
// Batch 5（拆分自 `tools.rs`）：`WebSearch` / `SemanticSearch` —— 结果类型、商业搜索主源
// （bocha / tavily / exa / firecrawl / deepseek）、兜底链入口、daemon 语义检索，
// 以及共用的 HTTP 客户端与封顶读体。
//
// **纯机械搬运，零行为变更**：`tools.rs` 以 `pub(crate) use crate::tools_web::*;` 原样转出，
// 调用方一字未改。抓取类兜底源（Bing RSS / Bing HTML / 百度）见 `tools_web_scrape.rs`。

use std::io::Read;
use std::time::Duration;

use serde_json::{json, Value};

use crate::tools::{inline_text, str_arg, truncate_chars, FETCH_MAX_REDIRECTS, FETCH_USER_AGENT};

// 抓取类兜底源的重导出：`WebSearch` 的兜底链与单测都从这里取。
pub(crate) use crate::tools_web_scrape::*;

// ── WebSearch ────────────────────────────────────────────────────
//
// 两级：主源 = 可配置的搜索 API（需 key），兜底 = 抓 Bing / 百度结果页（无需 key）。
//
// 为什么兜底不用 DuckDuckGo：实测本机（国内）连不上 html.duckduckgo.com（15s 超时，
// lite 版同样超时），「不配 key 也能搜」会变成空话；Bing（www / cn 均可达）与百度均通。
pub(crate) const BOCHA_ENDPOINT: &str = "https://api.bochaai.com/v1/web-search";
pub(crate) const TAVILY_ENDPOINT: &str = "https://api.tavily.com/search";
pub(crate) const EXA_ENDPOINT: &str = "https://api.exa.ai/search";
pub(crate) const FIRECRAWL_ENDPOINT: &str = "https://api.firecrawl.dev/v2/search";
/// DeepSeek 官方搜索（2026-11-05）：与模型**同源同 key**，见 `deepseek_search`。
pub(crate) const DEEPSEEK_SEARCH_ENDPOINT: &str = "https://api.deepseek.com/v1/tools/search";
/// DeepSeek `query` 官方限 128 字符（按字符，不是字节）
pub(crate) const DEEPSEEK_QUERY_MAX_CHARS: usize = 128;
pub(crate) const BING_SEARCH_ENDPOINT: &str = "https://www.bing.com/search";
pub(crate) const BAIDU_SEARCH_ENDPOINT: &str = "https://www.baidu.com/s";
/// 抓取类兜底源的最小间隔（秒）—— 官方未公开限流值，社区经验 1 req/s 是安全上限
pub(crate) const SCRAPE_MIN_INTERVAL_SECS: f64 = 1.1;
pub(crate) const SEARCH_TIMEOUT_SECS: u64 = 20;
pub(crate) const SEARCH_MAX_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const SEARCH_DEFAULT_COUNT: usize = 5;
pub(crate) const SEARCH_MAX_COUNT: usize = 10;
/// 单条摘要的字符上限 —— Exa 的 `text` 会带回整页正文，不截断一条就能吃光预算
pub(crate) const SEARCH_SNIPPET_CHARS: usize = 400;
/// 抓取类兜底源的 UA：Bing / 百度只对浏览器 UA 返回正常结果页（非浏览器 UA 给降级空壳）
pub(crate) const SCRAPE_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
    (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
/// 抓取类兜底源共用的 `Accept` —— 用浏览器那一串。**百度会拿它判「是不是浏览器」**：
/// 少一个 `Accept` 就回 1488 字节的验证页（见 `scrape_get` 的注释）。
pub(crate) const SCRAPE_ACCEPT: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8";

// ── WebSearch ────────────────────────────────────────────────────

/// 一条搜索结果
pub(crate) struct SearchHit {
    pub(crate) title: String,
    pub(crate) url: String,
    pub(crate) snippet: String,
}

/// 一个兜底抓取源：`(显示名, 抓取函数)`。
#[cfg(test)]
pub(crate) type SearchSource = (&'static str, fn(&str, usize) -> Result<Vec<SearchHit>, String>);

/// 主源服务商（`LUNAC_SEARCH_PROVIDER`，小写比较）。
///
/// **不做「猜服务商」**：key 只发给用户明确选中的那一家 —— 猜错等于把密钥递给无关的
/// 第三方服务器。未选 / 未知一律退回兜底源，并如实说明原因。
///
/// 例外是 `Deepseek`：它既是**模型供应商**又是**搜索供应商**，搜索与模型共用同一把 key
///（`LUNAC_AGENT_TOKEN`）。所以在没配任何搜索服务商时，`web_search` 会走
/// `vendor_search_target` 直接用它 —— 用户不必为了联网搜索再买一份搜索 API。
#[derive(Clone, Copy)]
pub(crate) enum SearchProvider {
    Bocha,
    Tavily,
    Exa,
    Firecrawl,
    Deepseek,
}

impl SearchProvider {
    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s {
            "bocha" => Some(Self::Bocha),
            "tavily" => Some(Self::Tavily),
            "exa" => Some(Self::Exa),
            "firecrawl" => Some(Self::Firecrawl),
            "deepseek" => Some(Self::Deepseek),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Bocha => "bocha",
            Self::Tavily => "tavily",
            Self::Exa => "exa",
            Self::Firecrawl => "firecrawl",
            Self::Deepseek => "deepseek",
        }
    }
}

/// 「模型供应商自带搜索 API」的判据（纯函数，便于单测）。
///
/// 命中条件（任一）：`LUNAC_AI_PROVIDER` 是 `deepseek`，或 agent 端点域名是
/// `api.deepseek.com`（自定义供应商填了 DeepSeek 地址也能识别）。`token` 为空直接不命中
/// —— 没有 key 的「直连」必然失败，不如老实走无 key 的兜底源。
///
/// 当前只有 DeepSeek 提供这种「搜索与模型同一个 key」的官方 API；将来别家（如 xAI /
/// Gemini grounding）接入时，在这里加分支并复用 `provider_search` 即可。
pub(crate) fn vendor_search_target(
    ai_provider: &str,
    agent_base_url: &str,
    token: &str,
) -> Option<(SearchProvider, String)> {
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    let provider = ai_provider.trim().to_ascii_lowercase();
    let base = agent_base_url.trim().to_ascii_lowercase();
    if provider == "deepseek" || base.contains("api.deepseek.com") {
        Some((SearchProvider::Deepseek, token.to_string()))
    } else {
        None
    }
}

/// 从进程环境读「供应商直连」的目标（宿主注入，见 `commands.rs::agent_envs`）
pub(crate) fn vendor_search() -> Option<(SearchProvider, String)> {
    vendor_search_target(
        &std::env::var("LUNAC_AI_PROVIDER").unwrap_or_default(),
        &std::env::var("LUNAC_AGENT_BASE_URL").unwrap_or_default(),
        &std::env::var("LUNAC_AGENT_TOKEN").unwrap_or_default(),
    )
}

/// 网页搜索。**主源 + 兜底**，两级都不调用模型：
///   ① 主源 —— `LUNAC_SEARCH_PROVIDER` 选定的搜索 API（需 `LUNAC_SEARCH_KEY`）；
///      没选服务商时，若**模型供应商自带搜索 API**（DeepSeek），用模型 key 直连
///   ② 兜底 —— Bing RSS → Bing HTML → 百度 HTML（无 key，见 `scraped_search`）
///
/// 两级的失败原因会一并回给模型（`[fallback] …`），否则「为什么结果这么差」
/// 在对话里无从诊断。`plan`（只读）档允许调用（网络只读），但**照常审批** ——
/// 查询串是外部数据出口，见 `gated_in_read_only`。
pub(crate) fn web_search(input: &Value) -> Result<String, String> {
    let query = str_arg(input, "query")?.trim().to_string();
    if query.is_empty() {
        return Err("query is empty".into());
    }
    let count = match input.get("count").and_then(Value::as_u64) {
        Some(n) => (n as usize).clamp(1, SEARCH_MAX_COUNT),
        None => SEARCH_DEFAULT_COUNT,
    };

    let provider = std::env::var("LUNAC_SEARCH_PROVIDER").unwrap_or_default();
    let provider = provider.trim().to_ascii_lowercase();
    let key = std::env::var("LUNAC_SEARCH_KEY").unwrap_or_default();
    let key = key.trim().to_string();
    let mut notes: Vec<String> = Vec::new();

    // ① 主源
    if provider.is_empty() {
        // 供应商直连：模型供应商自己提供搜索 API（当前 DeepSeek）⇒ 复用模型 key，
        // 用户不必单独再配搜索服务商。这是「有内置搜索就直接用」的默认路径。
        match vendor_search() {
            Some((sp, vkey)) => {
                crate::log::info(format!(
                    "WebSearch 走供应商直连：{}（复用模型 key）",
                    sp.name()
                ));
                match provider_search(sp, &query, count, &vkey) {
                    Ok(hits) if !hits.is_empty() => {
                        return Ok(format_hits(&query, sp.name(), &hits))
                    }
                    Ok(_) => notes.push(format!("{}（供应商直连）返回 0 条结果", sp.name())),
                    Err(e) => notes.push(format!("{}（供应商直连）失败：{e}", sp.name())),
                }
            }
            None => notes.push(
                "未选择搜索服务商，当前模型供应商也不提供搜索 API，已直接走兜底源".into(),
            ),
        }
    } else {
        match SearchProvider::parse(&provider) {
            None => notes.push(format!(
                "未知的搜索服务商 `{provider}`（可选 bocha / tavily / exa / firecrawl / deepseek）"
            )),
            Some(sp) => {
                // DeepSeek 的搜索与模型同源同 key：选了 deepseek 却没填搜索 key 时回落
                // 模型 key —— 否则「选了却不生效」。
                let key = if key.is_empty() && matches!(sp, SearchProvider::Deepseek) {
                    std::env::var("LUNAC_AGENT_TOKEN")
                        .unwrap_or_default()
                        .trim()
                        .to_string()
                } else {
                    key
                };
                if key.is_empty() {
                    notes.push(
                        "未配置搜索 API 密钥（设置 · AI · 搜索 API 密钥），已直接走兜底源"
                            .into(),
                    );
                } else {
                    match provider_search(sp, &query, count, &key) {
                        Ok(hits) if !hits.is_empty() => {
                            return Ok(format_hits(&query, sp.name(), &hits))
                        }
                        Ok(_) => notes.push(format!("{} 返回 0 条结果", sp.name())),
                        Err(e) => notes.push(format!("{} 失败：{e}", sp.name())),
                    }
                }
            }
        }
    }

    // ② 兜底：抓 Bing / 百度结果页
    match scraped_search(&query, count) {
        Ok((source, hits)) => {
            let mut out = format_hits(&query, source, &hits);
            out.push_str(&format!("\n\n[fallback] {}", notes.join("；")));
            Ok(out)
        }
        Err(e) => {
            notes.push(e);
            Err(format!("WebSearch failed: {}", notes.join("；")))
        }
    }
}

/// 只取结构化结果（给 `StickerSearch` 这类**同源**工具用）。
///
/// 与 [`web_search`] 走**同一套**来源链（主源服务商 → 供应商直连 → 兜底抓取），
/// 只是不回那串给人看的文本。之所以抽这一层而不是让调用方去解析 `format_hits`
/// 的输出：解析「模型看的文本」来取 URL 既脆又容易把说明文字当成结果。
///
/// 一个来源都拿不到时返回 `Err`（调用方自己决定降级 —— `StickerSearch` 会退回空列表）。
pub(crate) fn web_search_hits(query: &str, count: usize) -> Result<Vec<SearchHit>, String> {
    let count = count.clamp(1, SEARCH_MAX_COUNT);
    let provider = std::env::var("LUNAC_SEARCH_PROVIDER").unwrap_or_default();
    let provider = provider.trim().to_ascii_lowercase();
    let key = std::env::var("LUNAC_SEARCH_KEY").unwrap_or_default();
    let key = key.trim().to_string();
    let mut notes: Vec<String> = Vec::new();

    if provider.is_empty() {
        if let Some((sp, vkey)) = vendor_search() {
            match provider_search(sp, query, count, &vkey) {
                Ok(hits) if !hits.is_empty() => return Ok(hits),
                Ok(_) => notes.push(format!("{}（供应商直连）返回 0 条结果", sp.name())),
                Err(e) => notes.push(format!("{}（供应商直连）失败：{e}", sp.name())),
            }
        }
    } else if let Some(sp) = SearchProvider::parse(&provider) {
        // DeepSeek 的搜索与模型同源同 key：选了 deepseek 却没填搜索 key 时回落模型 key。
        let key = if key.is_empty() && matches!(sp, SearchProvider::Deepseek) {
            std::env::var("LUNAC_AGENT_TOKEN")
                .unwrap_or_default()
                .trim()
                .to_string()
        } else {
            key
        };
        if key.is_empty() {
            notes.push("未配置搜索 API 密钥，已直接走兜底源".into());
        } else {
            match provider_search(sp, query, count, &key) {
                Ok(hits) if !hits.is_empty() => return Ok(hits),
                Ok(_) => notes.push(format!("{} 返回 0 条结果", sp.name())),
                Err(e) => notes.push(format!("{} 失败：{e}", sp.name())),
            }
        }
    } else {
        notes.push(format!("未知的搜索服务商 `{provider}`"));
    }

    match scraped_search(query, count) {
        Ok((_, hits)) => Ok(hits),
        Err(e) => {
            notes.push(e);
            Err(notes.join("；"))
        }
    }
}

/// 主源分发：五家只差 endpoint / 鉴权头 / 响应字段名
pub(crate) fn provider_search(
    sp: SearchProvider,
    query: &str,
    count: usize,
    key: &str,
) -> Result<Vec<SearchHit>, String> {
    match sp {
        SearchProvider::Bocha => bocha_search(query, count, key),
        SearchProvider::Tavily => tavily_search(query, count, key),
        SearchProvider::Exa => exa_search(query, count, key),
        SearchProvider::Firecrawl => firecrawl_search(query, count, key),
        SearchProvider::Deepseek => deepseek_search(query, count, key),
    }
}

/// 主源共用的 POST + JSON。非 2xx 把正文前 200 字符带回 —— 401（key 无效）、
/// 429（超额度）、402（欠费）的原因都在正文里，否则模型只看到一句「HTTP 401」。
pub(crate) fn post_json(
    endpoint: &str,
    auth_header: &str,
    auth_value: &str,
    body: &Value,
) -> Result<Value, String> {
    let client = http_client(SEARCH_TIMEOUT_SECS)?;
    let resp = client
        .post(endpoint)
        .header(auth_header, auth_value)
        .header(reqwest::header::USER_AGENT, FETCH_USER_AGENT)
        .json(body)
        .send()
        .map_err(|e| e.to_string())?;

    let status = resp.status();
    let (text, _) = read_body_capped(resp, SEARCH_MAX_BYTES)?;
    if !status.is_success() {
        let brief: String = text.trim().chars().take(200).collect();
        return Err(format!("HTTP {status} {brief}"));
    }
    serde_json::from_str(&text).map_err(|e| format!("bad json: {e}"))
}

/// 一条 JSON 结果 → `SearchHit`。标题/摘要各家字段名不一，按给定顺序取第一个存在的；
/// URL 缺失或不是 http(s) 的条目直接丢弃（给模型的链接必须能点开）。
pub(crate) fn json_hit(v: &Value, title_key: &str, url_key: &str, snippet_keys: &[&str]) -> Option<SearchHit> {
    let url = v.get(url_key).and_then(Value::as_str)?.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    let text_at = |keys: &[&str]| -> String {
        keys.iter()
            .find_map(|k| v.get(*k).and_then(Value::as_str))
            .map(inline_text)
            .unwrap_or_default()
    };
    Some(SearchHit {
        title: text_at(&[title_key]),
        url: url.to_string(),
        snippet: truncate_chars(&text_at(snippet_keys), SEARCH_SNIPPET_CHARS),
    })
}

pub(crate) fn json_hits(
    items: Option<&Vec<Value>>,
    title_key: &str,
    url_key: &str,
    snippet_keys: &[&str],
) -> Vec<SearchHit> {
    items
        .map(|arr| {
            arr.iter()
                .filter_map(|r| json_hit(r, title_key, url_key, snippet_keys))
                .collect()
        })
        .unwrap_or_default()
}

/// 博查 Web Search：`POST /v1/web-search` + `Authorization: Bearer BOCHA-…`。
/// 国内直连、中文结果最好；`summary:true` 让每条结果多带一段较长的摘要。
/// 响应兼容 Bing Search API 的形状 `webPages.value[]`，外面包了一层 `data`。
pub(crate) fn bocha_search(query: &str, count: usize, key: &str) -> Result<Vec<SearchHit>, String> {
    let v = post_json(
        BOCHA_ENDPOINT,
        reqwest::header::AUTHORIZATION.as_str(),
        &format!("Bearer {key}"),
        &json!({ "query": query, "summary": true, "freshness": "noLimit", "count": count }),
    )?;
    let items = v
        .pointer("/data/webPages/value")
        .or_else(|| v.pointer("/webPages/value"))
        .and_then(Value::as_array);
    Ok(json_hits(items, "name", "url", &["summary", "snippet"]))
}

/// Tavily Search：`POST /search` + `Authorization: Bearer tvly-…`。
/// 只取 `results[].title/url/content`；`include_answer`/`include_raw_content`
/// 一律关掉 —— 摘要是另一个模型生成的，我们不替主模型做判断，且按 token 计费。
pub(crate) fn tavily_search(query: &str, count: usize, key: &str) -> Result<Vec<SearchHit>, String> {
    let v = post_json(
        TAVILY_ENDPOINT,
        reqwest::header::AUTHORIZATION.as_str(),
        &format!("Bearer {key}"),
        &json!({
            "query": query,
            "max_results": count,
            "search_depth": "basic",
            "include_answer": false,
            "include_raw_content": false,
            "include_images": false,
        }),
    )?;
    Ok(json_hits(
        v.get("results").and_then(Value::as_array),
        "title",
        "url",
        &["content"],
    ))
}

/// Exa Search：`POST /search` + `x-api-key`。`text:true` 会带回整页正文，
/// 摘要必须按 `SEARCH_SNIPPET_CHARS` 截断。
pub(crate) fn exa_search(query: &str, count: usize, key: &str) -> Result<Vec<SearchHit>, String> {
    let v = post_json(
        EXA_ENDPOINT,
        "x-api-key",
        key,
        &json!({ "query": query, "numResults": count, "text": true }),
    )?;
    Ok(json_hits(
        v.get("results").and_then(Value::as_array),
        "title",
        "url",
        &["text", "summary"],
    ))
}

/// Firecrawl Search：`POST /v2/search` + `Authorization: Bearer fc-…`，
/// 结果在 `data.web[]`，`description` 即默认的 Highlights 摘要。
pub(crate) fn firecrawl_search(query: &str, count: usize, key: &str) -> Result<Vec<SearchHit>, String> {
    let v = post_json(
        FIRECRAWL_ENDPOINT,
        reqwest::header::AUTHORIZATION.as_str(),
        &format!("Bearer {key}"),
        &json!({ "query": query, "limit": count }),
    )?;
    Ok(json_hits(
        v.pointer("/data/web").and_then(Value::as_array),
        "title",
        "url",
        &["description"],
    ))
}

/// DeepSeek 官方搜索：`POST /v1/tools/search` + 与模型**同一个** `Authorization: Bearer`。
///
/// 2026-11-05 接入。官方口径（docs.deepseek.com 的 Search / Fetch 工具页）：
///   · `query` 1–128 字符（按字符，超长会被拒 ⇒ 这里先截断）
///   · `count` 1–50（本侧上限 10，见 `SEARCH_MAX_COUNT`）
///   · `results[]` 里 `summary` 是 600–800 字的摘要（给模型读），`snippet` 更短
///   · `need_content=false`：不要整页正文 —— 需要全文时让模型再用 `WebFetch`
/// 计费按「成功请求」计（$0.75/千次），所以失败/空结果不会产生费用。
pub(crate) fn deepseek_search(query: &str, count: usize, key: &str) -> Result<Vec<SearchHit>, String> {
    let q: String = query.chars().take(DEEPSEEK_QUERY_MAX_CHARS).collect();
    let v = post_json(
        DEEPSEEK_SEARCH_ENDPOINT,
        reqwest::header::AUTHORIZATION.as_str(),
        &format!("Bearer {key}"),
        &json!({ "query": q, "count": count, "need_content": false }),
    )?;
    Ok(json_hits(
        v.get("results").and_then(Value::as_array),
        "title",
        "url",
        &["summary", "snippet"],
    ))
}

/// 读取宿主注入的 daemon 环境变量；空白值视为未设置。
pub(crate) fn daemon_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// `SemanticSearch`：调用本地 daemon 的 `/api/core/semantic/search`。
///
/// 只读、免审批；daemon 未启动 / 环境变量缺失时返回**结构化提示**而不是硬错误，
/// 模型可以直接把「需要宿主先启动 daemon」转述给用户。
pub(crate) fn semantic_search(input: &Value) -> Result<String, String> {
    let port = daemon_env("LUNAC_DAEMON_PORT");
    let token = daemon_env("LUNAC_DAEMON_TOKEN");
    semantic_search_with_daemon(input, port.as_deref(), token.as_deref())
}

/// 可测试的 `SemanticSearch` 核心：daemon 地址与 token 由调用方注入。
pub(crate) fn semantic_search_with_daemon(
    input: &Value,
    port: Option<&str>,
    token: Option<&str>,
) -> Result<String, String> {
    let query = input
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if query.is_empty() {
        return Err("SemanticSearch requires a non-empty \"query\"".into());
    }
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(10)
        .clamp(1, 50);
    let source = input
        .get("source")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(source) = source {
        if !source.eq_ignore_ascii_case("code")
            && !source.eq_ignore_ascii_case("memory")
            && !source.eq_ignore_ascii_case("image")
        {
            return Err("SemanticSearch \"source\" must be \"code\", \"memory\" or \"image\"".into());
        }
    }
    let port = port.map(str::trim).filter(|value| !value.is_empty());
    let token = token.map(str::trim).filter(|value| !value.is_empty());
    let (Some(port), Some(token)) = (port, token) else {
        let mut missing: Vec<&str> = Vec::new();
        if port.is_none() {
            missing.push("LUNAC_DAEMON_PORT");
        }
        if token.is_none() {
            missing.push("LUNAC_DAEMON_TOKEN");
        }
        return Ok(json!({
            "ok": false,
            "error": "daemon_env_unset",
            "missing": missing,
            "hint": "SemanticSearch needs the local Lunac daemon, but its host environment \
                     variables are not set in this agent process. Start the desktop app (or \
                     lunac-daemon) and retry; the host injects LUNAC_DAEMON_PORT and \
                     LUNAC_DAEMON_TOKEN automatically.",
        })
        .to_string());
    };
    if !port.chars().all(|ch| ch.is_ascii_digit()) {
        return Ok(json!({
            "ok": false,
            "error": "daemon_port_invalid",
            "hint": "LUNAC_DAEMON_PORT must be a numeric TCP port (e.g. 38471).",
            "value": port,
        })
        .to_string());
    }
    let url = format!("http://127.0.0.1:{port}/api/core/semantic/search");
    let mut body = json!({ "query": query, "limit": limit });
    if let Some(source) = source {
        body["source"] = json!(source.to_ascii_lowercase());
    }
    let client = http_client(10)?;
    let response = client
        .post(&url)
        .header(reqwest::header::AUTHORIZATION.as_str(), format!("Bearer {token}"))
        .json(&body)
        .send()
        .map_err(|error| {
            format!(
                "SemanticSearch could not reach the local daemon at {url}: {error}. \
                 Is lunac-daemon running?"
            )
        })?;
    let status = response.status();
    let (text, _truncated) = read_body_capped(response, 4 * 1024 * 1024)?;
    if !status.is_success() {
        return Err(format!(
            "SemanticSearch daemon returned HTTP {status}: {}",
            crate::log::truncate_chars(text.trim(), 800)
        ));
    }
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| format!("SemanticSearch daemon returned non-JSON: {error}"))?;
    Ok(format_semantic_search_results(query, source, &value))
}

/// 把 daemon 的 `{ results: [SearchHit...], latencyMs, fallbackToBm25 }` 排版成模型可读文本。
pub(crate) fn format_semantic_search_results(query: &str, source: Option<&str>, value: &Value) -> String {
    let results = value
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let latency = value.get("latencyMs").and_then(Value::as_u64).unwrap_or(0);
    let diffusion = value
        .get("diffusionLatencyMs")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let fallback = value
        .get("fallbackToBm25")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let source_note = source
        .map(|value| format!(" (source={value})"))
        .unwrap_or_default();
    if results.is_empty() {
        return format!(
            "No semantic matches for \"{query}\"{source_note}. \
             daemon {latency} ms; diffusion {diffusion:.2} ms; fallback_to_bm25={fallback}."
        );
    }
    let mut out = format!(
        "Semantic matches for \"{query}\"{source_note}: {} result(s); \
         daemon {latency} ms; diffusion {diffusion:.2} ms; fallback_to_bm25={fallback}.\n",
        results.len()
    );
    for (index, hit) in results.iter().enumerate() {
        let path = hit.get("path").and_then(Value::as_str).unwrap_or("?");
        let symbol = hit.get("symbol").and_then(Value::as_str).unwrap_or("");
        let source_kind = hit
            .get("source_kind")
            .and_then(Value::as_str)
            .unwrap_or("");
        let start = hit.get("start_line").and_then(Value::as_u64).unwrap_or(0);
        let end = hit.get("end_line").and_then(Value::as_u64).unwrap_or(0);
        let score = hit.get("rrf_score").and_then(Value::as_f64).unwrap_or(0.0);
        let snippet = hit
            .get("snippet")
            .and_then(Value::as_str)
            .unwrap_or("")
            .replace(['\r', '\n'], " ");
        let location = if start > 0 {
            format!("{path}:{start}-{end}")
        } else {
            path.to_string()
        };
        out.push_str(&format!(
            "{}. [{source_kind}] {location} (rrf {score:.4})",
            index + 1
        ));
        if !symbol.is_empty() {
            out.push_str(&format!(" — {symbol}"));
        }
        out.push('\n');
        if !snippet.is_empty() {
            out.push_str(&format!(
                "   {}\n",
                crate::log::truncate_chars(&snippet, 240)
            ));
        }
    }
    out.trim_end().to_string()
}

/// 统一的 HTTP 客户端（超时由调用方给；重定向上限与 WebFetch 一致）
pub(crate) fn http_client(timeout_secs: u64) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .redirect(reqwest::redirect::Policy::limited(FETCH_MAX_REDIRECTS))
        .build()
        .map_err(|e| format!("build http client: {e}"))
}

/// 读取响应体并封顶（多读 1 字节判断是否被截断），返回 (文本, 是否截断)
pub(crate) fn read_body_capped(
    resp: reqwest::blocking::Response,
    cap: u64,
) -> Result<(String, bool), String> {
    let mut buf = Vec::new();
    resp.take(cap + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("read response body: {e}"))?;
    let truncated = buf.len() as u64 > cap;
    if truncated {
        buf.truncate(cap as usize);
    }
    Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
}

pub(crate) fn format_hits(query: &str, source: &str, hits: &[SearchHit]) -> String {
    let mut out = format!("Query: {query}\nSource: {source}\n");
    for (i, h) in hits.iter().enumerate() {
        out.push_str(&format!("\n{}. {}", i + 1, h.title));
        out.push_str(&format!("\n   {}", h.url));
        if !h.snippet.is_empty() {
            out.push_str(&format!("\n   {}", h.snippet));
        }
        out.push('\n');
    }
    out
}
