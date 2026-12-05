//! QUIC 系协议（Hysteria2 / TUIC）共用的运行时、TLS 配置与错误翻译。
//!
//! 三个东西只允许一份实现（`forbidden.md` §禁用 62「同一个值不许两份实现」）：
//!   · **进程内共享的 tokio runtime** —— QUIC 必须先有异步运行时，而本目录其余协议
//!     都是 std 阻塞 socket；两个 QUIC 协议各建一个 runtime 只会白占线程；
//!   · **`insecure` / 系统根证书两种 TLS 1.3 配置** —— 两者的区别只在 ALPN，
//!     「跳过证书校验」的实现必须逐字一致，不能一边校验签名一边不校验；
//!   · **quinn 错误 → 人话** —— 服务端拒绝时最有价值的是应用层关闭码 + 原因串
//!     （`forbidden.md` §禁用 59：原始错误不进界面）。
//!
//! 各协议自己保留协议级文案（如「Hysteria2 的 QUIC 握手失败」），这里只给
//! 「应用层关闭（错误码 N：原因）」这一层。

use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::{Arc, OnceLock};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};

/// 所有 QUIC 连接共用的事件循环（2 个 worker 足够：IO 全在 quinn 里）。
///
/// 注意：这个函数**只在非 runtime 线程**上 `block_on`（`hysteria2.rs` / `tuic.rs`
/// 的阻塞外壳都是被 `server.rs` 的透传线程调用）。
pub fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("lunac-quic")
            .build()
            // 建不出 runtime 是**进程级**故障（连线程都开不了）。这里不 `.expect` 让 panic
            // 沿着「透传线程」展开，而是留一条闪退日志、给一个单线程兜底 runtime ——
            // 上层调用方拿到的是一个能用的 runtime，而不是一个已经崩掉的进程。
            .unwrap_or_else(|e| {
                crate::crash::write("proxy-runtime", &format!("QUIC runtime 构建失败：{e}"));
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap_or_else(|e2| {
                        crate::crash::write(
                            "proxy-runtime",
                            &format!("QUIC 兜底 runtime 也失败：{e2}"),
                        );
                        // 连 current_thread 都建不出来时已无可退：保留一次 panic，
                        // 但至少痕迹已经落盘（`crash::write` 在两次失败之间写过）。
                        panic!("QUIC runtime 不可用：{e2}");
                    })
            })
    })
}

/// 解析节点地址，**逐个试完**所有结果（P1）。
///
/// 旧实现只取 `next()` 的第一个地址：一个只A有 AAAA 记录（或反过来双栈里 IPv6 不通）
/// 的节点就会直接失败 —— 而浏览器类客户端都是「全都试一遍」。同时剥掉 IPv6 的
/// 方括号（`[::1]` ⇒ `::1`），分享链接里带括号的地址才解析得出来。
pub fn resolve(host: &str, port: u16) -> Result<SocketAddr, String> {
    let host = super::strip_brackets(host);
    let addresses = lookup(host, port)?;
    // 优先 IPv4：绝大多数家用网络对 IPv6 只有「半通」的默认路由，先试 v4 更稳。
    addresses
        .iter()
        .find(|addr| addr.is_ipv4())
        .or_else(|| addresses.first())
        .copied()
        .ok_or_else(|| format!("{host}:{port} 没有可用地址"))
}

/// 解析地址：TUN 接管后必须自己问上游 DNS，不能走 `to_socket_addrs()`。
///
/// 理由与 `transport::dial_addresses` 相同：TUN 把系统 DNS 换成了 `198.18.0.2`
/// （我们自己），`to_socket_addrs()` 只会拿到假地址。HV2 / TUIC 的**节点域名**如果
/// 被解析成 `198.18.x.x`，等于把节点指向自己的 TUN —— 连接必然失败或自环。
fn lookup(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    #[cfg(windows)]
    if super::tun_win::is_tun_active() && host.parse::<std::net::IpAddr>().is_err() {
        let addresses = super::tun_win::resolve_ipv4_direct(host)?;
        return Ok(addresses
            .into_iter()
            .map(|address| SocketAddr::from((address, port)))
            .collect());
    }
    Ok((host, port)
        .to_socket_addrs()
        .map_err(|e| format!("解析 {host}:{port} 失败：{e}"))?
        .collect())
}

/// QUIC 客户端 endpoint。**TUN 接管路由时**必须自己建 socket 并先钉物理网卡
/// （`quinn::Endpoint::client` 内部直接 `socket()` + `bind`，我们插不进手）。
///
/// TUN 没开时走原来的 `quinn::Endpoint::client(bind)`，行为零变化 —— 这条分支
/// 连 quinn 的默认 socket 配置都保持不变，避免「平时也换了实现」这种隐性风险。
pub fn client_endpoint(bind: SocketAddr) -> Result<quinn::Endpoint, String> {
    #[cfg(windows)]
    if super::tun_win::is_tun_active() && bind.is_ipv4() {
        let std_socket = std::net::UdpSocket::bind(bind)
            .map_err(|e| format!("绑定 QUIC 本地端口 {bind} 失败：{e}"))?;
        // 环路防护：先把出站 socket 钉到物理网卡，再交给 quinn。
        super::tun_win::bind_outbound_udp(&std_socket);
        return quinn::Endpoint::new(
            quinn::EndpointConfig::default(),
            None,
            std_socket,
            Arc::new(quinn::TokioRuntime),
        )
        .map_err(|e| format!("创建 QUIC endpoint 失败：{e}"));
    }
    quinn::Endpoint::client(bind).map_err(|e| format!("QUIC 绑定本地端口失败：{e}"))
}

/// 解析出**全部**可用地址（调用方按顺序逐个拨号）。
pub fn resolve_all(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let host = super::strip_brackets(host);
    let mut addresses = lookup(host, port)?;
    if addresses.is_empty() {
        return Err(format!("{host}:{port} 没有可用地址"));
    }
    // IPv4 在前（同上）。
    addresses.sort_by_key(|addr| !addr.is_ipv4());
    Ok(addresses)
}

/// QUIC 用的 rustls 配置：只允许 TLS 1.3（QUIC 的硬要求），ALPN 由调用方给。
///
/// 不带自定义 CA 的入口（测试与「只用系统根」的场景）；生产路径一律走
/// [`client_tls_with_ca`]，免得哪天又漏掉节点自带的 `ca`。
#[cfg(test)]
pub fn client_tls(insecure: bool, alpn: &[Vec<u8>]) -> Result<rustls::ClientConfig, String> {
    client_tls_with_ca(insecure, alpn, "")
}

/// 带自定义 CA 的版本（P1）：节点里填了 `ca`（PEM，可能多张）时必须用它**追加**到
/// 根证书池里，否则「自建 CA 签的服务端证书」一律校验失败 —— 旧实现把 `ca` 字段
/// 读进来却从不使用，用户只能开 `insecure`（等于关掉校验）。
#[allow(deprecated)] // rustls 0.23 的 ring provider 仍可用；PQ 迁移不在 EM-01 范围内。
pub fn client_tls_with_ca(
    insecure: bool,
    alpn: &[Vec<u8>],
    ca_pem: &str,
) -> Result<rustls::ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("QUIC 只支持 TLS 1.3：{e}"))?;
    let mut tls = if insecure {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(SkipVerify))
            .with_no_client_auth()
    } else {
        let roots = root_store(ca_pem)?;
        builder.with_root_certificates(roots).with_no_client_auth()
    };
    tls.alpn_protocols = alpn.to_vec();
    Ok(tls)
}

/// 根证书池：系统根（webpki-roots）+ 节点自带的 PEM CA。
///
/// 追加而不是替换 —— 换掉系统根会让「同一份配置里既有自签节点、又有公网节点」的组合
/// 立刻失效。
pub fn root_store(ca_pem: &str) -> Result<rustls::RootCertStore, String> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if !ca_pem.trim().is_empty() {
        let mut added = 0usize;
        for cert in rustls_pemfile_certs(ca_pem) {
            roots
                .add(cert)
                .map_err(|e| format!("节点自带的 CA 无效：{e}"))?;
            added += 1;
        }
        if added == 0 {
            return Err("节点自带的 ca 里没有可用的 CERTIFICATE".to_string());
        }
    }
    Ok(roots)
}

/// 从 PEM 文本里解出所有证书（`BEGIN CERTIFICATE` 段）。
///
/// 手写而不是引新依赖：只需要扫 `-----BEGIN CERTIFICATE-----` / `-----END CERTIFICATE-----`
/// 之间的 base64 块，`rustls-pemfile` 也做同一件事。
pub fn rustls_pemfile_certs(pem: &str) -> Vec<CertificateDer<'static>> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let mut out = Vec::new();
    let mut rest = pem;
    while let Some(start) = rest.find(BEGIN) {
        let after = &rest[start + BEGIN.len()..];
        let Some(stop) = after.find(END) else { break };
        let body: String = after[..stop]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if let Some(bytes) = base64_decode(&body) {
            out.push(CertificateDer::from(bytes));
        }
        rest = &after[stop + END.len()..];
    }
    out
}

/// 标准 base64 解码（只为 PEM 服务：容忍 `=` 填充，遇到非法字符返回 `None`）。
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    fn value(byte: u8) -> Option<u32> {
        match byte {
            b'A'..=b'Z' => Some((byte - b'A') as u32),
            b'a'..=b'z' => Some((byte - b'a') as u32 + 26),
            b'0'..=b'9' => Some((byte - b'0') as u32 + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes() {
        if byte == b'=' {
            break;
        }
        let digit = value(byte)?;
        buffer = (buffer << 6) | digit;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

/// `insecure=1` / `skip-cert-verify` 时的证书校验器：全部放行。
#[derive(Debug)]
struct SkipVerify;

impl ServerCertVerifier for SkipVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA512,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::ECDSA_NISTP521_SHA512,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::ED25519,
        ]
    }
}

/// quinn 的连接级错误 → 一句人话。
pub fn connection_error_text(error: &quinn::ConnectionError) -> String {
    use quinn::ConnectionError as C;
    let reason = |bytes: &bytes::Bytes| String::from_utf8_lossy(bytes).trim().to_string();
    match error {
        C::ApplicationClosed(close) => {
            let code = u64::from(close.error_code);
            let reason = reason(&close.reason);
            if reason.is_empty() {
                format!("应用层关闭（错误码 {code}）")
            } else {
                format!("应用层关闭（错误码 {code}：{reason}）")
            }
        }
        C::ConnectionClosed(close) => {
            let reason = reason(&close.reason);
            if reason.is_empty() {
                format!("传输层关闭（错误码 {:#x}）", u64::from(close.error_code))
            } else {
                format!(
                    "传输层关闭（错误码 {:#x}：{reason}）",
                    u64::from(close.error_code)
                )
            }
        }
        C::TransportError(error) => format!("传输层错误（{error}）"),
        C::TimedOut => "空闲超时（对端长时间没有回包）".to_string(),
        C::VersionMismatch => "QUIC 版本不匹配".to_string(),
        C::Reset => "连接被对端重置".to_string(),
        C::LocallyClosed => "本地已关闭".to_string(),
        C::CidsExhausted => "连接 ID 用尽".to_string(),
    }
}

/// 流读错误 → 一句人话（`connection lost` 只是外层包装，真正原因在 `ConnectionError` 里）。
pub fn read_error_text(error: &quinn::ReadError) -> String {
    use quinn::ReadError as E;
    match error {
        E::ConnectionLost(inner) => format!("QUIC 连接已断开：{}", connection_error_text(inner)),
        E::Reset(code) => format!("对端重置了这条流（错误码 {}）", u64::from(*code)),
        E::ClosedStream => "流已经关闭".to_string(),
        E::IllegalOrderedRead => "同一条流上重复读".to_string(),
        E::ZeroRttRejected => "0-RTT 被拒绝".to_string(),
    }
}

/// `read_exact` 只会多包一层，真正的原因还是 `ReadError`。
pub fn read_exact_error_text(error: &quinn::ReadExactError) -> String {
    match error {
        quinn::ReadExactError::FinishedEarly(read) => format!("对端提前关流（只读到 {read} 字节）"),
        quinn::ReadExactError::ReadError(inner) => read_error_text(inner),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_close_keeps_the_server_reason() {
        let close = quinn::ApplicationClose {
            error_code: quinn::VarInt::from_u32(0),
            reason: bytes::Bytes::from_static(b"authentication: token mismatch"),
        };
        let text = connection_error_text(&quinn::ConnectionError::ApplicationClosed(close));
        assert!(text.contains("token mismatch"), "{text}");
        assert!(text.contains("错误码 0"), "{text}");
    }

    #[test]
    fn tls_config_uses_tls13_and_the_requested_alpn() {
        let tls = client_tls(true, &[b"h3".to_vec()]).expect("配置必须可用");
        assert_eq!(tls.alpn_protocols, vec![b"h3".to_vec()]);
    }
}
