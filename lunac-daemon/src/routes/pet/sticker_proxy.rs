//! 外网表情包安全代理（Wave 2）：`GET /api/pet/sticker/fetch?url=<encoded>`。
//!
//! 为什么要有它：桌宠气泡里的贴纸来自外网（`StickerSearch` 搜到的直链）。让
//! `<img src="https://…">` 直接去外网有两个问题 —— ① 拿到的东西无法校验（可能
//! 是带脚本的 SVG，也可能是一张 HTML 钓鱼页），② 用户 IP / UA 直接暴露给任意第三方。
//! 所以统一走本机代理，四道闸：
//!
//!   1. **协议白名单**：只认 `http://` / `https://`，且 URL 不许带用户名 / 密码；
//!   2. **SSRF 防护**：DNS 解析后**逐个** IP 过 [`is_blocked_ip`]，连接时把域名钉到
//!      已校验的那个 IP（防 DNS rebinding 的 TOCTOU）；
//!   3. **重定向逐跳重验**：最多 3 跳，每一跳都重新做协议 + 解析 + IP 校验；
//!   4. **体积与类型**：流式读取硬限 5 MB，且只按 **Magic Bytes** 放行
//!      PNG / JPEG / GIF / WebP —— SVG / HTML / 脚本一律拒（返回 415）。
//!
//! 真正的字节搬运在 `lunac_core::pet::fetch_remote_hop`（daemon crate 没有 HTTP / TLS
//! 客户端依赖，而 lunac-core 本来就有 `reqwest::blocking`）；本模块只负责**判定**。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};

use super::*;

/// 单张贴纸的字节硬限（5 MB）。
const MAX_STICKER_BYTES: usize = lunac_core::pet::REMOTE_FETCH_MAX_BYTES;

/// 最多跟 3 跳重定向（每一跳都要重新过 IP 校验）。
const MAX_REDIRECTS: usize = 3;

/// `GET /api/pet/sticker/fetch?url=<encoded>`。
pub(super) fn sticker_fetch(target: &str) -> Response {
    let Some(raw) = query_param(target, "url") else {
        return Response::error("400 Bad Request", "缺少 url 参数");
    };
    match fetch_sticker(&raw) {
        Ok((mime, bytes)) => Response::bytes("200 OK", mime, bytes),
        Err((status, message)) => Response::error(status, message),
    }
}

/// 通过校验的抓取目标：URL + 要钉住的 `(域名, IP)`（IP 字面量时无需钉）。
struct FetchTarget {
    url: String,
    pin_host: Option<String>,
    pin_addr: Option<SocketAddr>,
}

/// 校验一个待抓取的 URL：协议 → 主机 → DNS → 逐个 IP 过黑名单。
///
/// 只要解析结果里有**任何一个**落点被禁，整条请求就拒掉 —— 不做「挑个好的连」：
/// DNS 轮询下攻击者总能轮到坏的那个。
fn validate_sticker_url(raw: &str) -> Result<FetchTarget, String> {
    let parsed = url::Url::parse(raw.trim()).map_err(|_| "URL 格式不合法".to_string())?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => return Err(format!("只允许 http:// 或 https://（收到 {other}://）")),
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("URL 不允许携带用户名 / 密码".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "URL 缺少主机名".to_string())?
        .to_string();
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| "URL 端口无法解析".to_string())?;
    let addrs: Vec<SocketAddr> = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|error| format!("域名解析失败（{host}）：{error}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("域名解析为空：{host}"));
    }
    for addr in &addrs {
        if is_blocked_ip(addr.ip()) {
            return Err(format!(
                "目标地址被拒绝（回环 / 内网 / 链路本地 / 保留段）：{}",
                addr.ip()
            ));
        }
    }
    // 只有「域名」才需要钉 IP；IP 字面量本来就直连，没有二次解析的余地。
    let (pin_host, pin_addr) = match parsed.host() {
        Some(url::Host::Domain(_)) => match addrs.first() {
            Some(addr) => (Some(host), Some(*addr)),
            None => (None, None),
        },
        _ => (None, None),
    };
    Ok(FetchTarget {
        url: parsed.to_string(),
        pin_host,
        pin_addr,
    })
}

/// 抓一张贴纸：校验 → 逐跳抓取 → 类型校验。
fn fetch_sticker(raw: &str) -> Result<(&'static str, Vec<u8>), (&'static str, String)> {
    let mut target = validate_sticker_url(raw).map_err(|error| ("400 Bad Request", error))?;
    let mut hops = 0usize;
    loop {
        let pinned = match (target.pin_host.as_deref(), target.pin_addr) {
            (Some(host), Some(addr)) => Some((host, addr)),
            _ => None,
        };
        let hop = lunac_core::pet::fetch_remote_hop(&target.url, pinned, MAX_STICKER_BYTES)
            .map_err(|error| ("502 Bad Gateway", error))?;
        if (300..400).contains(&hop.status) {
            if hops >= MAX_REDIRECTS {
                return Err((
                    "400 Bad Request",
                    format!("重定向超过 {MAX_REDIRECTS} 跳"),
                ));
            }
            let location = hop
                .location
                .ok_or_else(|| ("502 Bad Gateway", "重定向响应缺少 Location".to_string()))?;
            // 相对跳转要按当前 URL 解析成绝对地址。
            let base = url::Url::parse(&target.url)
                .map_err(|_| ("400 Bad Request", "URL 格式不合法".to_string()))?;
            let next = base
                .join(&location)
                .map_err(|_| ("400 Bad Request", format!("重定向地址不合法：{location}")))?;
            // 每一跳都重新跑协议 + DNS + IP 校验（防「公网 302 到内网」）。
            target = validate_sticker_url(next.as_str()).map_err(|error| ("400 Bad Request", error))?;
            hops += 1;
            continue;
        }
        if !(200..300).contains(&hop.status) {
            return Err(("502 Bad Gateway", format!("远端返回 HTTP {}", hop.status)));
        }
        let Some(mime) = detect_safe_image_mime(&hop.body) else {
            return Err((
                "415 Unsupported Media Type",
                "远端内容不是受支持的位图（只认 PNG / JPEG / GIF / WebP）".to_string(),
            ));
        };
        return Ok((mime, hop.body));
    }
}

/// 这个 IP 是不是**必须拒绝**的落点（SSRF 防护的核心，纯函数）。
///
/// 拦截：回环、私网、链路本地、ULA、未指定、组播、广播、文档等保留段；
/// IPv6 还要拆出 `::ffff:a.b.c.d` 这类内嵌 IPv4 的写法再判一遍。
///
/// **刻意放行 `198.18.0.0/15`**：Clash / Mihomo / Sing-Box 等代理的 TUN 模式
/// （Fake-IP 段，RFC 2544 借位）会把所有外网域名解析到这个虚拟段里再由 TUN
/// 接管转发。按「保留段」一刀切会把开了代理的用户全部拦死 —— 而它并不是
/// 真实的可达内网地址（真正要挡的回环 / 私网 / 链路本地元数据另有判定）。
pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_ipv4(v4),
        IpAddr::V6(v6) => is_blocked_ipv6(v6),
    }
}

/// IPv4 黑名单。
fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    if ip.is_loopback()               // 127.0.0.0/8
        || ip.is_private()            // 10/8、172.16/12、192.168/16
        || ip.is_link_local()         // 169.254.0.0/16（云元数据就在这儿）
        || ip.is_unspecified()        // 0.0.0.0
        || ip.is_broadcast()          // 255.255.255.255
        || ip.is_multicast()          // 224.0.0.0/4
        || ip.is_documentation()      // 192.0.2.0/24 等
    {
        return true;
    }
    // 100.64.0.0/10（运营商级 NAT）、192.0.0.0/24（IETF 协议保留）。
    // 注意这里**没有** `198.18.0.0/15`：那是代理 TUN / Fake-IP 的常用段，必须放行。
    (a == 100 && (64..128).contains(&b)) || (a == 192 && b == 0 && c == 0)
}

/// IPv6 黑名单。
fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return true;
    }
    let segments = ip.segments();
    let first = segments[0];
    // fc00::/7（ULA）、fe80::/10（链路本地）。
    if (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80 {
        return true;
    }
    // `::a.b.c.d` / `::ffff:a.b.c.d`：内嵌 IPv4，按 IPv4 的规则再判一遍
    // （不这么做，`http://[::ffff:127.0.0.1]/` 就能绕过黑名单）。
    let head_zero = segments[..5].iter().all(|segment| *segment == 0);
    if head_zero && (segments[5] == 0 || segments[5] == 0xffff) {
        let embedded = Ipv4Addr::from(((segments[6] as u32) << 16) | segments[7] as u32);
        if is_blocked_ipv4(embedded) {
            return true;
        }
    }
    false
}

/// 只按 **Magic Bytes** 判定图片类型（不信 `Content-Type`，也不看扩展名）。
///
/// 只放行四种位图：PNG / JPEG / GIF / WebP。SVG（`<svg>`）与 HTML（`<!DOCTYPE` /
/// `<html>`）本质是文本、可以带脚本，**坚决拒绝** —— 返回 `None`。
pub fn detect_safe_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    // WebP：`RIFF` + 4 字节长度 + `WEBP`。
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{detect_safe_image_mime, is_blocked_ip};
    use std::net::IpAddr;

    fn ip(raw: &str) -> IpAddr {
        raw.parse().expect("测试用 IP 必须可解析")
    }

    #[test]
    fn blocked_ips_are_rejected() {
        for raw in [
            "127.0.0.1",        // 回环
            "10.0.0.1",         // 私网 10/8
            "192.168.1.1",      // 私网 192.168/16
            "172.16.0.1",       // 私网 172.16/12
            "169.254.169.254",  // 链路本地（云元数据）
            "0.0.0.0",          // 未指定
            "::1",              // IPv6 回环
            "::",               // IPv6 未指定
            "fe80::1",          // IPv6 链路本地
            "fc00::1",          // IPv6 ULA
            "::ffff:127.0.0.1", // IPv4 映射回环
        ] {
            assert!(is_blocked_ip(ip(raw)), "{raw} 应该被拦截");
        }
    }

    #[test]
    fn public_ips_are_allowed() {
        for raw in ["93.184.216.34", "8.8.8.8", "2606:2800:220:1:248:1893:25c8:1946"] {
            assert!(!is_blocked_ip(ip(raw)), "{raw} 应该放行");
        }
    }

    #[test]
    fn tun_fake_ip_range_is_allowed() {
        // Clash / Mihomo / Sing-Box 的 TUN Fake-IP 段（198.18.0.0/15）必须放行，
        // 否则开了代理的用户一张外网表情包都拉不到。
        for raw in [
            "198.18.0.5",
            "198.18.0.1",
            "198.18.255.254",
            "198.19.0.1",
            "198.19.255.254",
        ] {
            assert!(!is_blocked_ip(ip(raw)), "{raw} 是 Fake-IP，必须放行");
        }
        // 紧邻但它不属于该段：198.20.0.1 本来就是公网，同样不该被拦。
        assert!(!is_blocked_ip(ip("198.20.0.1")));
    }

    #[test]
    fn safe_image_magic_bytes_are_allowed() {
        let png = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00];
        assert_eq!(detect_safe_image_mime(&png), Some("image/png"));
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        assert_eq!(detect_safe_image_mime(&jpeg), Some("image/jpeg"));
        assert_eq!(detect_safe_image_mime(b"GIF89a\x01\x00"), Some("image/gif"));
        assert_eq!(detect_safe_image_mime(b"GIF87a\x01\x00"), Some("image/gif"));
        let webp = b"RIFF\x24\x00\x00\x00WEBPVP8 ";
        assert_eq!(detect_safe_image_mime(webp), Some("image/webp"));
    }

    #[test]
    fn svg_and_html_are_rejected() {
        let payloads: [&[u8]; 6] = [
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>",
            b"<html><body><script>alert(1)</script></body></html>",
            b"<!DOCTYPE html><html></html>",
            b"  <svg onload=alert(1)>",
            b"RIFF\x24\x00\x00\x00AVI LIST",
            b"",
        ];
        for payload in payloads {
            assert_eq!(detect_safe_image_mime(payload), None);
        }
    }
}
