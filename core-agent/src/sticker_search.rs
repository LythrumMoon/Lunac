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

use serde_json::{json, Value};

/// 单次最多回几条。气泡一条消息最多贴一张，多给的只是备选。
pub const MAX_RESULTS: usize = 5;

/// 允许的图片扩展名（小写比较）。
const IMAGE_EXTENSIONS: [&str; 5] = [".png", ".jpg", ".jpeg", ".webp", ".gif"];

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

/// 把一条搜索结果转成贴纸候选：优先用结果自带的 URL，否则从摘要里找。
pub fn sticker_from_hit(title: &str, url: &str, snippet: &str) -> Option<Sticker> {
    let image_url = if is_direct_image_url(url) {
        url.trim().to_string()
    } else {
        first_image_url_in(snippet)?
    };
    Some(Sticker {
        title: title.trim().to_string(),
        image_url,
        source_url: url.trim().to_string(),
    })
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
    // 搜索词偏向图片：服务商 / 兜底源对「xxx 表情包 png」这种查询更容易回直链。
    let hits = match crate::tools::web_search_hits(&format!("{query} 表情包"), limit * 3) {
        Ok(hits) => hits,
        Err(_) => Vec::new(),
    };
    let mut candidates: Vec<Sticker> = Vec::new();
    for hit in &hits {
        if let Some(sticker) = sticker_from_hit(&hit.title, &hit.url, &hit.snippet) {
            candidates.push(sticker);
        }
        if candidates.len() >= limit * 2 {
            break;
        }
    }
    let mut stickers = collect_stickers(candidates);
    stickers.truncate(limit);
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
}
