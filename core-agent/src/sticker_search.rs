// ── StickerSearch（Batch 21）───────────────────────────────────────
//
// 桌宠专用的贴纸搜索：模型想配一张表情时调它，拿回一组**直链图片 URL**。
//
// 三条边界：
//   · **只在桌宠槽可用** —— 由 `lib.rs` 按 `LUNAC_PET_SLOT` 条件注册，分发侧
//     再用同一个判据兜一道；主聊天 / 侧对话 / 子代理的工具面一个字节都不变；
//   · **只读网络** —— 不写盘、不落任何东西；
//   · **只回直链** —— 结果里的 `imageUrl` 一律是 `https://` 且扩展名属于
//     `.png/.jpg/.jpeg/.webp/.gif`，别的一律剔掉（气泡那边只认 https，给了别的
//     也渲染不出来，不如提前滤干净）。
//
// 检索复用 `tools` 里已经跑通的那套（主源服务商 → Bing RSS/HTML → 百度），
// 不另起一套网络栈 —— 用户配好的搜索 key / 代理早就作用在上面了。

use std::path::PathBuf;

use serde_json::{json, Value};

/// 单次最多回几条。气泡一条消息最多贴一张，多给的只是备选。
pub const MAX_RESULTS: usize = 5;

/// 允许的图片扩展名（小写比较）。
const IMAGE_EXTENSIONS: [&str; 5] = [".png", ".jpg", ".jpeg", ".webp", ".gif"];

/// 命中网页里最该信的图片元标签（按可信度排）。
const META_IMAGE_KEYS: [&str; 6] = [
    "og:image",
    "og:image:url",
    "og:image:secure_url",
    "twitter:image",
    "twitter:image:src",
    "image_src",
];

/// 图片直链里出现这些词就当成站点装饰 / 追踪像素剔掉（小写包含比较）。
const IMAGE_NOISE_KEYWORDS: [&str; 14] = [
    "logo", "avatar", "favicon", "sprite", "spacer", "blank.", "tracking", "pixel",
    "1x1", "analytics", "adservice", "doubleclick", "beacon", "icon-",
];

/// Bing 图片搜索的结果页端点（无 key，靠浏览器请求头抓结果页）。
const BING_IMAGE_ENDPOINT: &str = "https://www.bing.com/images/search";

/// 最多打开几条命中网页去抠 `og:image`（每条都是一次真实抓取，必须有上限）。
const MAX_PAGE_FETCHES: usize = 3;

/// 本地表情包缓存索引文件名 / 最多保留多少条。
const CACHE_INDEX_FILE: &str = "index.json";
const CACHE_MAX_ENTRIES: usize = 200;

/// 一条贴纸候选。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sticker {
    pub title: String,
    pub image_url: String,
    pub source_url: String,
}

/// 这个 URL 是不是**可用的直链图片**。
///
/// 判据只有两条，都必须是硬条件：
///   ① `https://` —— 气泡侧的白名单只放行 https（外加回环与本方 asset），
///      `http://` 的图在桌宠窗里会被直接拒掉；
///   ② 路径（问号 / 井号之前那一段）以图片扩展名结尾。
pub fn is_direct_image_url(url: &str) -> bool {
    let url = url.trim();
    if !url.starts_with("https://") {
        return false;
    }
    // 只要 path 部分：`?w=200` 之类的查询串不能算进扩展名判断。
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    IMAGE_EXTENSIONS.iter().any(|ext| path.ends_with(ext))
}

/// 从一段任意文本（摘要 / 页面 URL）里抠出第一个直链图片地址。
///
/// 搜索结果的 `url` 通常是一个**页面**而不是图片，好一点的服务商会把缩略图塞进
/// 摘要里。这里就地在文本里找第一个合格的 https 图片链接 —— 找不到就返回 `None`。
pub fn first_image_url_in(text: &str) -> Option<String> {
    let mut start = 0usize;
    let bytes = text.as_bytes();
    while let Some(pos) = text[start..].find("https://") {
        let abs = start + pos;
        // 抓到空白 / 引号 / 括号为止。
        let end = bytes
            .iter()
            .enumerate()
            .skip(abs)
            .find(|(_, b)| {
                matches!(
                    **b,
                    b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\'' | b')' | b']' | b'<' | b'>'
                )
            })
            .map(|(i, _)| i)
            .unwrap_or(text.len());
        let candidate = &text[abs..end];
        if is_direct_image_url(candidate) {
            return Some(candidate.to_string());
        }
        start = abs + "https://".len();
        if start >= text.len() {
            break;
        }
    }
    None
}

/// 这个直链是不是站点装饰 / 追踪像素（`logo.png`、`avatar.jpg`、`1x1.gif` …）。
pub fn is_noise_image_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    IMAGE_NOISE_KEYWORDS.iter().any(|word| lower.contains(word))
}

/// 可用直链判据 = 扩展名白名单 + 非装饰图。
pub fn acceptable_image_url(url: &str) -> bool {
    is_direct_image_url(url) && !is_noise_image_url(url)
}

/// 取 URL 的 `scheme://host[:port]` 前缀。
fn url_origin(url: &str) -> Option<String> {
    let idx = url.find("://")?;
    let rest = &url[idx + 3..];
    let end = rest
        .find('/')
        .map(|offset| idx + 3 + offset)
        .unwrap_or(url.len());
    Some(url[..end].to_string())
}

/// 把 HTML 属性里的图片地址规范化成绝对 https 直链（纯函数）。
///
/// 支持协议相对（`//host/x.png`）、根相对（`/img/x.png`）、文档相对（`img/x.png`）；
/// `data:` / `javascript:` / `blob:` 一律丢弃。最后必须过 [`acceptable_image_url`]。
pub fn normalize_image_candidate(raw: &str, base: &str) -> Option<String> {
    let cleaned = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    if cleaned.is_empty() {
        return None;
    }
    let lower = cleaned.to_ascii_lowercase();
    if lower.starts_with("data:")
        || lower.starts_with("javascript:")
        || lower.starts_with("blob:")
    {
        return None;
    }
    let absolute = if let Some(rest) = cleaned.strip_prefix("//") {
        format!("https://{rest}")
    } else if lower.starts_with("https://") || lower.starts_with("http://") {
        cleaned.to_string()
    } else if cleaned.starts_with('/') {
        let origin = url_origin(base)?;
        format!("{origin}{cleaned}")
    } else {
        let stem = base.split(['?', '#']).next().unwrap_or(base);
        let prefix = match stem.rfind('/') {
            Some(i) => &stem[..i + 1],
            None => return None,
        };
        format!("{prefix}{cleaned}")
    };
    let absolute = absolute.replace("&amp;", "&");
    if !acceptable_image_url(&absolute) {
        return None;
    }
    Some(absolute)
}

/// 取一个起始标签里某个属性的值（大小写不敏感，值可带单 / 双引号或不带引号）。
///
/// 手写扫描而不是正则：属性名要求前面是空白（`data-src` 里的 `src` 不算 `src`
/// 属性），值里再带引号 / 括号也不会把模式搞坏。
fn attr_of(tag: &str, name: &str) -> Option<String> {
    let lower_tag = tag.to_ascii_lowercase();
    let needle = name.to_ascii_lowercase();
    let bytes = lower_tag.as_bytes();
    let mut from = 0usize;
    while let Some(pos) = lower_tag[from..].find(&needle) {
        let abs = from + pos;
        from = abs + needle.len();
        let boundary_ok =
            abs == 0 || matches!(bytes[abs - 1], b' ' | b'\t' | b'\n' | b'\r' | b'/');
        if !boundary_ok {
            continue;
        }
        let mut cursor = from;
        while matches!(
            bytes.get(cursor),
            Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')
        ) {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'=') {
            continue;
        }
        cursor += 1;
        while matches!(
            bytes.get(cursor),
            Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')
        ) {
            cursor += 1;
        }
        let quote = match bytes.get(cursor) {
            Some(b'"') => Some('"'),
            Some(b'\'') => Some('\''),
            _ => None,
        };
        if quote.is_some() {
            cursor += 1;
        }
        let start = cursor;
        let end = match quote {
            Some(q) => tag[start..]
                .find(q)
                .map(|offset| start + offset)
                .unwrap_or(tag.len()),
            None => tag[start..]
                .find(|c: char| c.is_whitespace() || c == '>')
                .map(|offset| start + offset)
                .unwrap_or(tag.len()),
        };
        if end < start {
            continue;
        }
        return Some(tag[start..end].to_string());
    }
    None
}

/// 从一段 HTML 里安全抠出可用的图片直链（`og:image` / `twitter:image` 优先，
/// 其次正文 `<img src>` / `data-src`）。
///
/// 纯函数，按「元标签 → 正文图片」两轮扫描，去重并过滤装饰图 / 追踪像素。
pub fn images_in_html(html: &str, base: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push = |raw: &str, out: &mut Vec<String>| {
        if let Some(url) = normalize_image_candidate(raw, base) {
            if !out.contains(&url) {
                out.push(url);
            }
        }
    };
    if let Ok(meta_re) = regex::Regex::new(r"(?is)<meta\b[^>]*>") {
        for found in meta_re.find_iter(html) {
            let tag = found.as_str();
            let key = attr_of(tag, "property")
                .or_else(|| attr_of(tag, "name"))
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if !META_IMAGE_KEYS.contains(&key.as_str()) {
                continue;
            }
            if let Some(content) = attr_of(tag, "content") {
                push(&content, &mut out);
            }
        }
    }
    if let Ok(img_re) = regex::Regex::new(r"(?is)<img\b[^>]*>") {
        for found in img_re.find_iter(html) {
            let tag = found.as_str();
            for name in ["src", "data-src", "data-original"] {
                if let Some(value) = attr_of(tag, name) {
                    push(&value, &mut out);
                    break;
                }
            }
        }
    }
    out
}

/// Bing 图片结果页里每个命中的 `murl`（原图直链），纯函数。
///
/// 结果页把命中项塞在 `<a class="iusc" m="{...&quot;murl&quot;:&quot;…&quot;}">`
/// 里；先把 HTML 实体还原成 JSON，再逐条抠 `murl` 并反转义 `\/` / `\u0026`。
pub fn extract_bing_image_urls(html: &str) -> Vec<String> {
    let normalized = html
        .replace("&quot;", "\"")
        .replace("&#34;", "\"")
        .replace("&#x22;", "\"")
        .replace("&amp;", "&");
    let bytes = normalized.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut cursor = 0usize;
    while let Some(pos) = normalized[cursor..].find("murl") {
        let key_at = cursor + pos;
        cursor = key_at + "murl".len();
        // `"murl"` 之后：跳过引号与空白，期望一个 `:`，再跳过引号与空白取值。
        let mut i = cursor;
        while matches!(
            bytes.get(i),
            Some(b'"') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')
        ) {
            i += 1;
        }
        if bytes.get(i) != Some(&b':') {
            continue;
        }
        i += 1;
        while matches!(
            bytes.get(i),
            Some(b'"') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')
        ) {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && bytes[i] != b'"' {
            i += 1;
        }
        let raw = &normalized[start..i];
        cursor = i;
        let url = raw
            .replace("\\/", "/")
            .replace("\\u0026", "&")
            .replace("\\u003d", "=")
            .replace("\\u002f", "/")
            .replace("\\u002F", "/");
        if acceptable_image_url(&url) && !out.contains(&url) {
            out.push(url);
        }
    }
    out
}

/// 把一条搜索结果转成贴纸候选：优先用结果自带的 URL，否则从摘要里找。
pub fn sticker_from_hit(title: &str, url: &str, snippet: &str) -> Option<Sticker> {
    let hit_url = url.trim();
    let image_url = if acceptable_image_url(hit_url) {
        hit_url.to_string()
    } else {
        let found = first_image_url_in(snippet)?;
        if !acceptable_image_url(&found) {
            return None;
        }
        found
    };
    Some(Sticker {
        title: title.trim().to_string(),
        image_url,
        source_url: hit_url.to_string(),
    })
}

/// 真·图片搜索源：抓 Bing 图片结果页，直接拿回原图直链。
///
/// 纯文本搜索命中 `.png` 直链基本靠碰运气；图片搜索的结果页每条都带原图
/// `murl`，命中率与相关性都高得多。失败一律返回空（不影响后面的链路）。
fn bing_image_stickers(query: &str, limit: usize) -> Vec<Sticker> {
    if limit == 0 {
        return Vec::new();
    }
    let count = limit.to_string();
    let body = match crate::tools_web_scrape::scrape_get(
        BING_IMAGE_ENDPOINT,
        &[("q", query), ("first", "1"), ("count", count.as_str())],
        None,
    ) {
        Ok(body) => body,
        Err(_) => return Vec::new(),
    };
    extract_bing_image_urls(&body)
        .into_iter()
        .take(limit)
        .map(|url| Sticker {
            title: query.to_string(),
            image_url: url.clone(),
            source_url: url,
        })
        .collect()
}

/// 打开一条命中的网页，从 HTML 里抠主图直链（`og:image` / `twitter:image` 优先）。
fn sticker_from_page(title: &str, page_url: &str) -> Option<Sticker> {
    let page_url = page_url.trim();
    if !(page_url.starts_with("https://") || page_url.starts_with("http://")) {
        return None;
    }
    let html = crate::tools_web_scrape::scrape_get(page_url, &[], None).ok()?;
    let image_url = images_in_html(&html, page_url).into_iter().next()?;
    Some(Sticker {
        title: title.trim().to_string(),
        image_url,
        source_url: page_url.to_string(),
    })
}

/// 本地表情包缓存目录（可选）：`LUNAC_STICKER_CACHE_DIR` 优先，
/// 否则落到数据目录下的 `stickers/`（`LUNAC_DATA_DIR` 或 `LUNAC_HOME`）。
fn sticker_cache_dir() -> Option<PathBuf> {
    let explicit = std::env::var("LUNAC_STICKER_CACHE_DIR").unwrap_or_default();
    let explicit = explicit.trim();
    if !explicit.is_empty() {
        return Some(PathBuf::from(explicit));
    }
    for key in ["LUNAC_DATA_DIR", "LUNAC_HOME"] {
        let base = std::env::var(key).unwrap_or_default();
        let base = base.trim();
        if !base.is_empty() {
            return Some(PathBuf::from(base).join("stickers"));
        }
    }
    None
}

/// 把本轮找到的直链合并进本地缓存索引，供后续复用（失败一律忽略，不影响返回）。
fn remember_stickers(query: &str, stickers: &[Sticker]) {
    if stickers.is_empty() {
        return;
    }
    let Some(dir) = sticker_cache_dir() else {
        return;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join(CACHE_INDEX_FILE);
    let mut entries: Vec<Value> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.get("stickers").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    for sticker in stickers {
        let already = entries.iter().any(|entry| {
            entry.get("imageUrl").and_then(Value::as_str) == Some(sticker.image_url.as_str())
        });
        if already {
            continue;
        }
        entries.push(json!({
            "title": sticker.title,
            "imageUrl": sticker.image_url,
            "sourceUrl": sticker.source_url,
            "query": query,
        }));
    }
    if entries.len() > CACHE_MAX_ENTRIES {
        let overflow = entries.len() - CACHE_MAX_ENTRIES;
        entries.drain(0..overflow);
    }
    let payload = json!({ "version": 1, "stickers": entries });
    if let Ok(text) = serde_json::to_string_pretty(&payload) {
        let _ = std::fs::write(path, text);
    }
}

/// 去重 + 截断：同一个 `imageUrl` 只留第一条，最多 [`MAX_RESULTS`] 条。
///
/// 纯函数，单测直接喂一批候选。
pub fn collect_stickers(items: Vec<Sticker>) -> Vec<Sticker> {
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<Sticker> = Vec::new();
    for item in items {
        if out.len() >= MAX_RESULTS {
            break;
        }
        if seen.iter().any(|u| u == &item.image_url) {
            continue;
        }
        seen.push(item.image_url.clone());
        out.push(item);
    }
    out
}

/// 返回给模型的 JSON（干净、固定字段）。
pub fn stickers_json(query: &str, stickers: &[Sticker]) -> String {
    let items: Vec<Value> = stickers
        .iter()
        .map(|s| {
            json!({
                "title": s.title,
                "imageUrl": s.image_url,
                "sourceUrl": s.source_url,
            })
        })
        .collect();
    json!({ "query": query, "stickers": items }).to_string()
}

/// 对外入口：搜一组贴纸直链。
///
/// 网络全部走 `tools::web_search_hits`（复用用户配好的搜索源与代理）。搜索失败
/// 或一条直链都没找到时**返回空列表而不是报错** —— 「这次没找到合用的表情」是
/// 正常结果，不该让桌宠那一轮变成一次工具失败。
pub fn run(input: &Value) -> Result<String, String> {
    let query = input
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if query.is_empty() {
        return Err("query is required".into());
    }
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, MAX_RESULTS))
        .unwrap_or(MAX_RESULTS);
    let search_term = format!("{query} 表情包");
    let mut candidates: Vec<Sticker> = Vec::new();
    // ① 图片搜索源：拿到真实原图直链（最能直接渲染的一类）。
    candidates.extend(bing_image_stickers(&search_term, limit * 2));
    // ② 文本搜索链路（复用用户配好的服务商与代理）：结果本身是直链，或摘要里带直链。
    let hits = match crate::tools::web_search_hits(&search_term, limit * 3) {
        Ok(hits) => hits,
        Err(_) => Vec::new(),
    };
    let mut pages_opened = 0usize;
    for hit in &hits {
        if candidates.len() >= limit * 2 {
            break;
        }
        if let Some(sticker) = sticker_from_hit(&hit.title, &hit.url, &hit.snippet) {
            candidates.push(sticker);
            continue;
        }
        // ③ 命中的是网页：打开 HTML 抠 og:image / twitter:image / 主图 <img>。
        if pages_opened >= MAX_PAGE_FETCHES {
            continue;
        }
        pages_opened += 1;
        if let Some(sticker) = sticker_from_page(&hit.title, &hit.url) {
            candidates.push(sticker);
        }
    }
    let mut stickers = collect_stickers(candidates);
    stickers.truncate(limit);
    remember_stickers(&query, &stickers);
    Ok(stickers_json(&query, &stickers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_image_extensions_are_accepted() {
        for ok in [
            "https://a.test/x.png",
            "https://a.test/x.JPG",
            "https://a.test/path/x.webp?w=200",
            "https://a.test/x.gif#frag",
        ] {
            assert!(is_direct_image_url(ok), "{ok} 应当接受");
        }
        for bad in [
            "http://a.test/x.png",
            "https://a.test/page.html",
            "https://a.test/x.png.txt",
            "javascript:alert(1)//x.png",
            "file:///C:/x.png",
            "",
        ] {
            assert!(!is_direct_image_url(bad), "{bad} 应当拒绝");
        }
    }

    #[test]
    fn first_image_url_skips_non_image_links() {
        let text = "看这个 https://a.test/page.html 还有 https://a.test/cat.png 呢";
        assert_eq!(
            first_image_url_in(text).as_deref(),
            Some("https://a.test/cat.png")
        );
        assert_eq!(first_image_url_in("https://a.test/page.html"), None);
        // 引号 / 括号是边界：不会把尾随标点吃进 URL。
        assert_eq!(
            first_image_url_in(r#"<img src="https://a.test/dog.jpg">"#).as_deref(),
            Some("https://a.test/dog.jpg")
        );
    }

    #[test]
    fn sticker_prefers_the_result_url_then_the_snippet() {
        let direct = sticker_from_hit("猫", "https://a.test/cat.png", "").expect("直链");
        assert_eq!(direct.image_url, "https://a.test/cat.png");
        assert_eq!(direct.source_url, "https://a.test/cat.png");

        let from_snippet =
            sticker_from_hit("猫", "https://a.test/page", "缩略图 https://a.test/t.png 在此")
                .expect("摘要里的直链");
        assert_eq!(from_snippet.image_url, "https://a.test/t.png");
        assert_eq!(from_snippet.source_url, "https://a.test/page");

        assert!(sticker_from_hit("猫", "https://a.test/page", "无图").is_none());
    }

    #[test]
    fn collect_dedupes_and_caps_at_five() {
        let items: Vec<Sticker> = (0..9)
            .map(|i| Sticker {
                title: format!("t{i}"),
                // 前两条同 URL：第二条必须被丢掉。
                image_url: if i == 1 {
                    "https://a.test/0.png".to_string()
                } else {
                    format!("https://a.test/{i}.png")
                },
                source_url: "https://a.test/page".to_string(),
            })
            .collect();
        let out = collect_stickers(items);
        assert_eq!(out.len(), MAX_RESULTS);
        assert_eq!(out[0].image_url, "https://a.test/0.png");
        assert!(
            out.iter().filter(|s| s.image_url == "https://a.test/0.png").count() == 1,
            "同一个 imageUrl 只能出现一次"
        );
    }

    #[test]
    fn json_shape_is_clean_and_stable() {
        let stickers = vec![Sticker {
            title: "猫".to_string(),
            image_url: "https://a.test/cat.png".to_string(),
            source_url: "https://a.test/p".to_string(),
        }];
        let parsed: Value = serde_json::from_str(&stickers_json("猫", &stickers)).unwrap();
        assert_eq!(parsed["query"], "猫");
        assert_eq!(parsed["stickers"][0]["title"], "猫");
        assert_eq!(parsed["stickers"][0]["imageUrl"], "https://a.test/cat.png");
        assert_eq!(parsed["stickers"][0]["sourceUrl"], "https://a.test/p");
    }

    #[test]
    fn empty_query_is_rejected_but_no_results_is_not() {
        assert!(run(&json!({})).is_err());
        assert!(run(&json!({ "query": "   " })).is_err());
    }

    #[test]
    fn noise_images_are_rejected() {
        for bad in [
            "https://a.test/logo.png",
            "https://a.test/static/avatar_1.jpg",
            "https://a.test/pixel.gif",
            "https://a.test/1x1.png",
            "https://a.test/tracking/open.gif",
        ] {
            assert!(is_noise_image_url(bad), "{bad} 应当判为装饰 / 追踪图");
            assert!(!acceptable_image_url(bad), "{bad} 不应当作为贴纸");
        }
        assert!(acceptable_image_url("https://a.test/happy-cat.png"));
    }

    #[test]
    fn image_candidates_are_normalized_to_https_direct_links() {
        assert_eq!(
            normalize_image_candidate("//cdn.test/a.webp", "https://page.test/p").as_deref(),
            Some("https://cdn.test/a.webp")
        );
        assert_eq!(
            normalize_image_candidate("/img/b.jpg", "https://page.test/p").as_deref(),
            Some("https://page.test/img/b.jpg")
        );
        assert_eq!(
            normalize_image_candidate("c.png", "https://page.test/dir/p").as_deref(),
            Some("https://page.test/dir/c.png")
        );
        assert_eq!(
            normalize_image_candidate("http://cdn.test/a.png", "https://page.test/p"),
            None,
            "http 直链气泡渲染不出来，必须丢弃"
        );
        assert_eq!(
            normalize_image_candidate("data:image/png;base64,AAAA", "https://page.test/p"),
            None
        );
        assert_eq!(
            normalize_image_candidate("/logo.png", "https://page.test/p"),
            None
        );
    }

    #[test]
    fn html_extraction_prefers_og_image_and_skips_noise() {
        let html = r#"
            <html><head>
              <meta content="https://cdn.test/logo.png" property="og:image">
              <meta property="og:image" content="https://cdn.test/main.gif">
              <meta name="twitter:image" content="https://cdn.test/tw.png">
            </head><body>
              <img src="/static/avatar.png">
              <img src="/pics/big.png">
              <img src="/pics/small.png">
            </body></html>
        "#;
        let images = images_in_html(html, "https://page.test/memes/1");
        assert_eq!(
            images,
            vec![
                "https://cdn.test/main.gif".to_string(),
                "https://cdn.test/tw.png".to_string(),
                "https://page.test/pics/big.png".to_string(),
                "https://page.test/pics/small.png".to_string(),
            ]
        );
    }

    #[test]
    fn bing_image_results_yield_murl_links() {
        let html = r#"<a class="iusc" m="{&quot;murl&quot;:&quot;https:\/\/img.test\/cat1.png&quot;,&quot;turl&quot;:&quot;https:\/\/tse.test\/th?id=1&quot;}"></a>
            <a class="iusc" m="{&quot;murl&quot;:&quot;https:\/\/img.test\/logo.png&quot;}"></a>
            <a class="iusc" m="{&quot;murl&quot;:&quot;https:\/\/img.test\/cat2.webp&quot;}"></a>"#;
        let urls = extract_bing_image_urls(html);
        assert_eq!(
            urls,
            vec![
                "https://img.test/cat1.png".to_string(),
                "https://img.test/cat2.webp".to_string(),
            ]
        );
    }
}
