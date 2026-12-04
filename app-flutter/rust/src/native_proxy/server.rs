//! 入站服务器：SOCKS5（CONNECT）与 HTTP（CONNECT / 绝对 URI）共用同一个端口。
//!
//! 重建自 v1 `native_proxy/server.rs` 的 `handle_client`。分工：
//!   · 本文件只做「握手 + 目标解析 + 双向透传」；
//!   · 走直连还是节点由 `Shared::should_proxy` + `rules` 决定；
//!   · 协议 / 传输在 `ss.rs` / `trojan.rs` / `vless.rs` / `transport.rs`。
//!
//! 错误口径（v1 同款）：握手失败就给对端一个最小可理解的应答（SOCKS5 0x07 / HTTP 400 /
//! 502），并把原因打到 stderr；**绝不**把内部细节拼进 HTML 或假装连接成功。

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, TcpStream};
#[cfg(test)]
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use super::transport::{BoxStream, DIAL_TIMEOUT};
use super::{ss, transport, trojan, vless, Shared};

/// 握手阶段的读超时（客户端连上后不发请求时不要永久占线程）。
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// 一个被请求的目标。
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub host: String,
    pub port: u16,
}

/// 同时处理的入站连接上限（P1-18）。
///
/// 每条连接在 `pipe` 里要占一个上行线程 + 一块 1 MiB 的上行队列，且 `pipe` 会一直
/// 跑到连接关闭为止。浏览器开几十条隧道是常态，但没有上限就意味着「本机任意进程
/// （或任何扫到这个回环端口的东西）只要不断建连就能把宿主的线程和内存吃干」——
/// 一条连接 ≈ 1 个线程 + 至多 1 MiB，几千条就足以让进程死掉。
/// 256 条对单机代理足够宽松，同时把最坏情况钉死在「256 线程 / 256 MiB」。
const MAX_CONNECTIONS: usize = 256;

/// 当前在处理的连接数。
static ACTIVE_CONNECTIONS: AtomicUsize = AtomicUsize::new(0);

/// 连接名额：拿到就占一个，`Drop` 时归还 —— **任何**退出路径（正常结束、握手失败、
/// 线程 panic 展开）都会复位，不会留下「名额泄漏、越用越少」的假故障。
///
/// 计数器是**注入**的（`acquire_on`）：生产路径用进程级 `ACTIVE_CONNECTIONS`，单测可以
/// 用自己的 `AtomicUsize`，这样 `cargo test --lib` 并行跑别的代理测试时不会互相干扰
/// （历史故障：断言进程级计数器的测试被并发测试插队，出现 `left: 1, right: 0`）。
struct ConnectionSlot<'a> {
    counter: &'a AtomicUsize,
}

impl<'a> ConnectionSlot<'a> {
    /// 生产路径：占进程级名额（上限 `MAX_CONNECTIONS`）。
    fn acquire() -> Option<Self> {
        Self::acquire_on(&ACTIVE_CONNECTIONS, MAX_CONNECTIONS)
    }

    /// 名额已满时返回 `None`（调用方直接关掉对端）。
    fn acquire_on(counter: &'a AtomicUsize, cap: usize) -> Option<Self> {
        let mut current = counter.load(Ordering::Acquire);
        loop {
            if current >= cap {
                return None;
            }
            match counter.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(Self { counter }),
                Err(actual) => current = actual,
            }
        }
    }
}

impl Drop for ConnectionSlot<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

/// 当前连接数（诊断用）。生产路径不调它，只在 `-Quick` 类诊断里手动打开。
#[cfg(test)]
#[allow(dead_code)]
pub fn active_connections() -> usize {
    ACTIVE_CONNECTIONS.load(Ordering::Acquire)
}

pub fn handle_client(mut client: TcpStream, shared: std::sync::Arc<Shared>) {
    // 名额先于一切：满了就不读不写，直接把对端关掉（省掉线程与缓冲）。
    let Some(_slot) = ConnectionSlot::acquire() else {
        let _ = client.shutdown(Shutdown::Both);
        return;
    };
    let _ = client.set_nodelay(true);
    let _ = client.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
    let mut first = [0u8; 1];
    if client.read_exact(&mut first).is_err() {
        return;
    }
    // `PROCESS-NAME` 规则要回答「这条连接是哪个进程发起的」。
    // 没有这类规则就不枚举 TCP 表（每次 1–3 ms，浏览器开一堆连接时不值得白花）。
    let process = if shared.needs_process() {
        // 带重试：刚建立的连接有时还查不到（内核表刷新延迟 / OpenProcess 暂时失败），
        // 只查一次会让 `PROCESS-NAME` 规则随机失效（P1）。
        super::process::name_for_peer_retry(&client)
    } else {
        None
    };
    let result = if first[0] == 0x05 {
        socks5(&mut client, &shared, process.as_deref())
    } else {
        http(&mut client, first[0], &shared, process.as_deref())
    };
    if let Err(reason) = result {
        eprintln!("[lunac-proxy] 入站连接结束：{reason}");
    }
}

fn socks5(
    client: &mut TcpStream,
    shared: &std::sync::Arc<Shared>,
    process: Option<&str>,
) -> Result<(), String> {
    // greeting：ver=5, nmethods, methods —— 版本号已经在 `handle_client` 里读过，
    // 这里只读方法数（再读一次 ver 会把 nmethods 当版本号，直接判成「不是 SOCKS5」）。
    let mut count = [0u8; 1];
    read_exact(client, &mut count).map_err(|e| format!("SOCKS5 greeting 读取失败：{e}"))?;
    if count[0] == 0 {
        let _ = client.write_all(&[0x05, 0xFF]);
        return Err("SOCKS5 客户端没有提供认证方法".to_string());
    }
    let mut methods = vec![0u8; count[0] as usize];
    read_exact(client, &mut methods).map_err(|e| format!("SOCKS5 methods 读取失败：{e}"))?;
    if !methods.contains(&0x00) {
        let _ = client.write_all(&[0x05, 0xFF]);
        return Err("客户端不支持无认证方式".to_string());
    }
    client
        .write_all(&[0x05, 0x00])
        .map_err(|e| format!("SOCKS5 方法应答失败：{e}"))?;

    // request：ver, cmd, rsv, atyp, addr, port
    let mut head = [0u8; 4];
    read_exact(client, &mut head).map_err(|e| format!("SOCKS5 请求头读取失败：{e}"))?;
    // 请求头的 VER / RSV 必须校验（P1）：`ver != 5` 说明对端根本不是 SOCKS5，
    // `rsv != 0` 是规范要求必须为 0 的保留字节 —— 旧实现两个都不看，直接把后两字节
    // 当命令执行，畸形/假冒请求会被当成合法代理请求。
    if head[0] != 0x05 {
        let _ = client.write_all(&[0x05, 0x01, 0x00, 0x01, 0, 0, 0, 0, 0, 0]);
        return Err(format!("SOCKS5 请求头版本非法：0x{:02x}", head[0]));
    }
    if head[2] != 0x00 {
        reply_socks(client, 0x01)?;
        return Err(format!("SOCKS5 保留字节必须为 0，实际 0x{:02x}", head[2]));
    }
    let command = head[1];
    let target = read_socks_target(client, head[3])?;
    // 端口 0 不是合法目标（规范里端口是 1..=65535）。UDP ASSOCIATE 的「我不知道自己
    // 从哪个端口发」用的是 0，但那只在命令 0x03 的语义下成立。
    if target.port == 0 && command != 0x03 {
        reply_socks(client, 0x01)?;
        return Err("SOCKS5 目标端口为 0".to_string());
    }
    if command == 0x03 {
        // UDP ASSOCIATE：交给 udp.rs（只做直连）。
        return super::udp::serve(client, shared.as_ref(), target);
    }
    if command != 0x01 {
        reply_socks(client, 0x07)?;
        return Err(format!("SOCKS5 命令 0x{command:02x} 不支持"));
    }
    let remote = match dial(shared, &target, process) {
        Ok(remote) => remote,
        Err(reason) => {
            // 规则判「拒绝」⇒ 回 `0x02`（connection not allowed by ruleset），
            // 而不是通用的 `0x01`；客户端据此能区分「被规则拦了」和「网络不通」（P0-8）。
            let code = if shared.decide_route(&target.host, process).0 == super::Route::Rejected {
                0x02
            } else {
                0x01
            };
            let _ = reply_socks(client, code);
            return Err(reason);
        }
    };
    reply_socks(client, 0x00)?;
    pipe(client, remote, Vec::new(), shared.clone())
}

pub(crate) fn read_socks_target(client: &mut TcpStream, atyp: u8) -> Result<Target, String> {
    let host = match atyp {
        0x01 => {
            let mut octets = [0u8; 4];
            read_exact(client, &mut octets).map_err(|e| format!("SOCKS5 IPv4 读取失败：{e}"))?;
            Ipv4Addr::from(octets).to_string()
        }
        0x04 => {
            let mut octets = [0u8; 16];
            read_exact(client, &mut octets).map_err(|e| format!("SOCKS5 IPv6 读取失败：{e}"))?;
            Ipv6Addr::from(octets).to_string()
        }
        0x03 => {
            let mut len = [0u8; 1];
            read_exact(client, &mut len).map_err(|e| format!("SOCKS5 域名长度读取失败：{e}"))?;
            let mut name = vec![0u8; len[0] as usize];
            read_exact(client, &mut name).map_err(|e| format!("SOCKS5 域名读取失败：{e}"))?;
            String::from_utf8_lossy(&name).to_string()
        }
        // `0x08` = address type not supported（不是 `0x07`：那是命令不支持）。
        other => {
            let _ = client.write_all(&[0x05, 0x08, 0x00, 0x01, 0, 0, 0, 0, 0, 0]);
            return Err(format!("SOCKS5 地址类型 0x{other:02x} 不支持"));
        }
    };
    let mut port = [0u8; 2];
    read_exact(client, &mut port).map_err(|e| format!("SOCKS5 端口读取失败：{e}"))?;
    Ok(Target {
        host,
        port: u16::from_be_bytes(port),
    })
}

pub(crate) fn reply_socks(client: &mut TcpStream, code: u8) -> Result<(), String> {
    // 绑定地址一律给 0.0.0.0:0（客户端只用状态码）。
    let reply = [0x05, code, 0x00, 0x01, 0, 0, 0, 0, 0, 0];
    client
        .write_all(&reply)
        .map_err(|e| format!("SOCKS5 应答失败：{e}"))
}

fn http(
    client: &mut TcpStream,
    first: u8,
    shared: &std::sync::Arc<Shared>,
    process: Option<&str>,
) -> Result<(), String> {
    const MAX_HEAD: usize = 64 * 1024;
    let mut head = vec![first];
    let mut chunk = [0u8; 2048];
    let end = loop {
        if let Some(pos) = find_header_end(&head) {
            break pos;
        }
        if head.len() > MAX_HEAD {
            let _ = write_http_error(client, 431, "Request Header Fields Too Large");
            return Err("HTTP 请求头过大".to_string());
        }
        let read = client
            .read(&mut chunk)
            .map_err(|e| format!("HTTP 请求头读取失败：{e}"))?;
        if read == 0 {
            return Err("HTTP 客户端在请求头未完成时关闭".to_string());
        }
        head.extend_from_slice(&chunk[..read]);
    };
    let header_text = String::from_utf8_lossy(&head[..end]).to_string();
    let leftover = head[end..].to_vec();
    let mut lines = header_text.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let target_text = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("HTTP/1.1");
    if method.is_empty() || target_text.is_empty() {
        let _ = write_http_error(client, 400, "Bad Request");
        return Err("HTTP 请求行非法".to_string());
    }

    if method == "CONNECT" {
        let target = parse_authority(target_text)?;
        let remote = match dial(shared, &target, process) {
            Ok(remote) => remote,
            Err(reason) => {
                let _ = write_http_error(client, 502, "Bad Gateway");
                return Err(reason);
            }
        };
        client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .map_err(|e| format!("HTTP CONNECT 应答失败：{e}"))?;
        return pipe(client, remote, leftover, shared.clone());
    }

    if target_text.starts_with("https://") {
        let _ = write_http_error(client, 400, "Bad Request");
        return Err("HTTPS 绝对 URI 需要先 CONNECT".to_string());
    }
    if !target_text.starts_with("http://") {
        let _ = write_http_error(client, 400, "Bad Request");
        return Err("只支持 CONNECT 与 http:// 绝对 URI".to_string());
    }
    let url = url::Url::parse(target_text).map_err(|e| format!("绝对 URI 解析失败：{e}"))?;
    let host = url
        .host_str()
        .ok_or_else(|| "绝对 URI 缺主机".to_string())?
        .to_string();
    let port = url.port_or_known_default().unwrap_or(80);
    let target = Target { host, port };
    let mut remote = match dial(shared, &target, process) {
        Ok(remote) => remote,
        Err(reason) => {
            let _ = write_http_error(client, 502, "Bad Gateway");
            return Err(reason);
        }
    };
    // 重写请求行：绝对 URI → origin-form；**代理专用头必须剥掉**，并把连接语义改成
    // `Connection: close`（P1）。
    //
    // 不剥 `Proxy-Connection` / `Proxy-Authorization`：它们是给代理的，源站看见只会
    // 奇怪（`Proxy-Connection` 是非标准头）；认证信息更不能原样漏给源站。
    // 不改成 `close`：客户端到代理是 keep-alive，但代理到源站是**一次性**转发，
    // 回包读完就结束 —— 沿用 `keep-alive` 会让客户端以为这条源站连接还能复用。
    let mut path = url.path().to_string();
    if path.is_empty() {
        path.push('/');
    }
    if let Some(query) = url.query() {
        path.push('?');
        path.push_str(query);
    }
    let mut request = format!("{method} {path} {version}\r\n");
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let name = line.split(':').next().unwrap_or("").trim().to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "proxy-connection" | "proxy-authorization" | "connection" | "keep-alive"
        ) {
            continue;
        }
        // Host 头也要按绝对 URI 重写（客户端可能写的是代理地址）。
        if name == "host" {
            request.push_str(&format!("Host: {}\r\n", super::authority(&target.host, target.port)));
            continue;
        }
        request.push_str(line);
        request.push_str("\r\n");
    }
    request.push_str("Connection: close\r\n\r\n");
    remote
        .write_all(request.as_bytes())
        .map_err(|e| format!("转发 HTTP 请求头失败：{e}"))?;
    pipe(client, remote, leftover, shared.clone())
}

fn parse_authority(text: &str) -> Result<Target, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("CONNECT 目标为空".to_string());
    }
    if let Some(rest) = text.strip_prefix('[') {
        // [::1]:443
        let (host, tail) = rest
            .split_once(']')
            .ok_or_else(|| "CONNECT IPv6 地址缺右括号".to_string())?;
        let port = match tail.strip_prefix(':') {
            // 端口必须**校验**（P1）：旧实现 `parse().ok().unwrap_or(443)` 把
            // `example.com:abc` 之类悄悄当成 443，出问题根本查不出来。
            Some(value) => value
                .parse::<u16>()
                .map_err(|_| format!("CONNECT 端口非法：{value}"))?,
            None if tail.is_empty() => 443,
            None => return Err(format!("CONNECT IPv6 地址尾部非法：{tail}")),
        };
        if port == 0 {
            return Err("CONNECT 端口不能为 0".to_string());
        }
        return Ok(Target {
            host: host.to_string(),
            port,
        });
    }
    match text.rsplit_once(':') {
        Some((host, port)) => {
            let port = port
                .parse::<u16>()
                .map_err(|_| format!("CONNECT 端口非法：{port}"))?;
            if port == 0 {
                return Err("CONNECT 端口不能为 0".to_string());
            }
            Ok(Target {
                host: host.to_string(),
                port,
            })
        }
        None => Ok(Target {
            host: text.to_string(),
            port: 443,
        }),
    }
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

fn write_http_error(client: &mut TcpStream, code: u16, text: &str) -> io::Result<()> {
    let body = format!("{code} {text}\n");
    let response = format!(
        "HTTP/1.1 {code} {text}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    client.write_all(response.as_bytes())
}

/// 建立到目标的连接（直连或经当前节点），并把这一跳记进请求日志。
///
/// 「走直连还是走节点」只由 [`Shared::decide_route`] 决定 —— 日志区展示的原因与
/// 真正拨号用的是同一份判定，不允许两处各写一套。
pub fn dial(shared: &Shared, target: &Target, process: Option<&str>) -> Result<BoxStream, String> {
    let (route, detail) = shared.decide_route(&target.host, process);
    match route {
        super::Route::Direct => {
            match transport::connect_tcp(&target.host, target.port, DIAL_TIMEOUT) {
                Ok(stream) => {
                    super::record_request(&target.host, target.port, route, detail);
                    Ok(Box::new(stream))
                }
                Err(e) => {
                    super::record_request(
                        &target.host,
                        target.port,
                        super::Route::Rejected,
                        format!("{detail}；直连失败：{e}"),
                    );
                    Err(format!("直连 {}:{} 失败：{e}", target.host, target.port))
                }
            }
        }
        super::Route::Rejected => {
            super::record_request(&target.host, target.port, route, detail.clone());
            Err(detail)
        }
        super::Route::Node => {
            let node = shared
                .active_node()
                .ok_or_else(|| "规则要求走节点，但引擎里没有节点".to_string())?
                .clone();
            match dial_node(&node, target) {
                Ok(stream) => {
                    super::record_request(&target.host, target.port, route, detail);
                    Ok(stream)
                }
                Err(reason) => {
                    super::record_request(
                        &target.host,
                        target.port,
                        super::Route::Rejected,
                        format!("{detail}；连接失败：{reason}"),
                    );
                    Err(reason)
                }
            }
        }
    }
}

/// 按**指定节点**建立到目标的连接（不看规则、不看当前选中项）。
///
/// 测速探针用：面板要对每个节点都测一次，不能临时切节点（会打断正在走的连接）。
pub fn dial_node(node: &super::Node, target: &Target) -> Result<BoxStream, String> {
    if !node.protocol.implemented() {
        return Err(format!(
            "自研引擎尚未重建 {} 协议（请换 ss / trojan / vless / vmess / anytls / hysteria2 / tuic 节点）",
            node.protocol.kind()
        ));
    }
    // Hysteria2 走 QUIC，没有「先建 TCP 传输」这一步，必须在 `connect_transport` 之前分叉。
    if let super::Protocol::Hysteria2 {
        password,
        obfs,
        obfs_password,
        insecure,
    } = &node.protocol
    {
        let config = super::hysteria2::Hysteria2Config {
            server: node.server.clone(),
            port: node.port,
            sni: node.tls.sni.clone(),
            // 分享链接里的 `insecure=1` 与 `allowInsecure` 任一为真即跳过证书校验。
            insecure: *insecure || node.tls.allow_insecure,
            password: password.clone(),
            obfs: obfs.clone(),
            obfs_password: obfs_password.clone(),
            ca: node.tls.ca.clone(),
        };
        return super::hysteria2::connect(&config, &target.host, target.port);
    }
    // TUIC 也走 QUIC：同样必须在 `connect_transport` 之前分叉。
    if let super::Protocol::Tuic {
        uuid,
        password,
        udp_relay_mode,
    } = &node.protocol
    {
        let config = super::tuic::TuicConfig {
            server: node.server.clone(),
            port: node.port,
            sni: node.tls.sni.clone(),
            insecure: node.tls.allow_insecure,
            alpn: node.tls.alpn.clone(),
            uuid: uuid.clone(),
            password: password.clone(),
            udp_relay_mode: udp_relay_mode.clone(),
            ca: node.tls.ca.clone(),
        };
        return super::tuic::connect(&config, &target.host, target.port);
    }
    // AnyTLS 也在 `connect_transport` 之前分叉：会话要先进池里复用，不能每条连接都拨一次 TLS。
    if let super::Protocol::AnyTls { password } = &node.protocol {
        let key = super::anytls::session_key_with(
            &node.server,
            node.port,
            &node.tls.sni,
            node.transport(),
            node.tls.allow_insecure,
            password,
            &node.tls.ca,
            &node.tls.alpn.join(","),
        );
        return super::anytls::connect_pooled(
            &key,
            || transport::connect_transport(node),
            password,
            &node.server,
            &target.host,
            target.port,
        );
    }
    // Xray 的 mux.cool：同一节点的多条 TCP 流共用一条到 `v1.mux.cool` 的底层连接。
    // 只对 VLESS / VMess / Trojan 生效（`mux.rs::connect_pooled` 会对其它协议如实报错）。
    if node.mux {
        return super::mux::connect_pooled(node, &target.host, target.port);
    }
    let stream = transport::connect_transport(node)?;
    match &node.protocol {
        super::Protocol::Ss {
            method,
            password,
            obfs,
        } => {
            // SIP003 simple-obfs 夹在「TCP」与「SS 的 salt / 地址头」之间。
            let stream = match obfs {
                Some(options) => super::ss_plugin::wrap(stream, options)?,
                None => stream,
            };
            ss::connect(stream, method, password, &target.host, target.port)
        }
        super::Protocol::Trojan { password } => {
            trojan::connect(stream, password, &target.host, target.port)
        }
        super::Protocol::Vless { uuid, flow } => {
            vless::connect(stream, uuid, flow, &target.host, target.port)
        }
        super::Protocol::Vmess {
            uuid,
            alter_id,
            authenticated_length,
            ..
        } => super::vmess::connect(
            stream,
            uuid,
            *alter_id,
            *authenticated_length,
            &target.host,
            target.port,
        ),
        other => Err(format!("自研引擎尚未重建 {} 协议", other.kind())),
    }
}

/// 下行读超时（`transport::Stream::set_read_timeout`）的收尾口径见 [`DOWN_POLL`]。
///
/// 旧实现在这里填 30s 并且让 `recv_timeout(30s)` 驱动整个循环 —— 结果是每个
/// 16 KiB 下行块都要等满 30s 才被搬走一次（P0-1）。现在：
///   · 可拆分的流 → 两个线程各跑一个方向，这里根本不设超时；
///   · 不可拆分的流 → [`DOWN_POLL`] = 20 ms。
///
/// `#[allow(dead_code)]`：它现在只在「握手阶段读超时」的语义上保留为文档常量，
/// 真正生效的是 [`DOWN_POLL`]。
#[allow(dead_code)]
pub const DOWN_IDLE: Duration = Duration::from_secs(30);

/// 非可拆分流（TLS / WS / 协议包装）的下行读**轮询粒度**。
///
/// 这种流上下行共用同一个对象，只能靠读超时把下行切成小片：取 20 ms 时，一个
/// 4 KB 的下行块最多被延后 20 ms，而空闲长连接每秒约 50 次 `read` 系统调用（可接受）。
/// **绝不能**取 30s：旧实现用 `recv_timeout(30s)` 驱动下行，队列里没上行数据时
/// `remote.read()` 会一直阻塞到 30s 超时才回头看一次 —— 每个 16 KiB 下行块都被拖
/// 30s，HTTP 直接「开了但是没内容」（P0-1 的原故障）。
pub(crate) const DOWN_POLL: Duration = Duration::from_millis(20);

/// 上行队列容量（**有界**）。旧实现用无界 `channel`：下行卡住（对端窗口满、
/// 远端慢）时上行线程会一直 `read` 客户端并把数据堆进队列 —— 一条烂隧道就能
/// 把宿主内存吃光。有界之后上行线程在队列满时阻塞，反压自然传到客户端（TCP
/// 窗口缩小），内存有上限。
///
/// 64 片 × 16 KiB = 1 MiB 单向缓冲：足够跑满千兆，又不会撑爆内存。
const UP_QUEUE_DEPTH: usize = 64;

/// 双向透传。
///
/// **两条路径**，按 `remote` 能不能拆成读写两个独立句柄分叉：
///   · 能拆（直连 `TcpStream` 一类的裸字节流）⇒ 两个线程各跑一个方向的全双工
///     `io::copy`，上下行互不牵制，千兆也能跑满；
///   · 不能拆（TLS / WS / 协议包装：它们有共享的加解密与帧状态）⇒ 上行仍在子线程、
///     下行在当线程，但**只用非阻塞 `try_recv` 驱动上行**，下行读超时取
///     [`DOWN_POLL`]（20 ms）这种响应粒度。绝不再让 `recv_timeout(30s)` 决定下行节奏。
/// TUN 的 accept 线程也要用它 —— 同一套全双工透传，不另写一份。
pub(super) fn pipe(
    client: &mut TcpStream,
    mut remote: BoxStream,
    pending: Vec<u8>,
    shared: std::sync::Arc<Shared>,
) -> Result<(), String> {
    // 握手阶段设的读超时必须在透传前清掉，否则长连接会被 30s 掐断。
    let _ = client.set_read_timeout(None);
    if !pending.is_empty() {
        shared.up.fetch_add(pending.len() as u64, Ordering::Relaxed);
        remote
            .write_all(&pending)
            .map_err(|e| format!("转发首个请求体失败：{e}"))?;
    }
    let client_read = client
        .try_clone()
        .map_err(|e| format!("复制客户端句柄失败：{e}"))?;
    match remote.try_clone_stream() {
        // ── 全双工：两个方向各有自己的句柄，互不阻塞 ──
        Some(mut remote_read) => {
            let _ = remote_read.set_read_timeout(None);
            let mut remote_write = remote;
            let up_shared = std::sync::Arc::clone(&shared);
            let upload = thread::Builder::new()
                .name("lunac-proxy-up".to_string())
                .spawn(move || {
                    upload_loop(client_read, &mut remote_write, &up_shared);
                    // 上行结束后把写侧关掉（半关闭：让远端看到 EOF，下行还能继续读）。
                    let _ = remote_write.shutdown_write();
                })
                .ok();
            download_loop(client, &mut remote_read, &shared);
            let _ = client.shutdown(Shutdown::Both);
            if let Some(handle) = upload {
                let _ = handle.join();
            }
            Ok(())
        }
        // ── 不可拆分：上行子线程 + 20 ms 响应粒度轮询（P0-1 的旧路径替换）──
        None => {
            let _ = remote.set_read_timeout(Some(DOWN_POLL));
            let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(UP_QUEUE_DEPTH);
            let up_shared = std::sync::Arc::clone(&shared);
            let upload = thread::Builder::new()
                .name("lunac-proxy-up".to_string())
                .spawn(move || {
                    let mut reader = client_read;
                    let mut chunk = vec![0u8; 16 * 1024];
                    loop {
                        match reader.read(&mut chunk) {
                            // 空 Vec 是「上行结束」的哨兵（半关闭：继续把下行读完再收摊）。
                            Ok(0) => {
                                let _ = tx.send(Vec::new());
                                break;
                            }
                            Ok(read) => {
                                up_shared.up.fetch_add(read as u64, Ordering::Relaxed);
                                // 队列满时这里阻塞（反压），不是无限堆内存。
                                if tx.send(chunk[..read].to_vec()).is_err() {
                                    break;
                                }
                            }
                            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
                            Err(_) => {
                                let _ = tx.send(Vec::new());
                                break;
                            }
                        }
                    }
                })
                .ok();
            let mut down = [0u8; 16 * 1024];
            let mut upload_open = true;
            let mut broken = false;
            while !broken {
                // ① 上行：**非阻塞**搬运。队列空就立刻回去读下行，绝不在这里睡。
                if upload_open {
                    loop {
                        match rx.try_recv() {
                            Ok(data) if data.is_empty() => {
                                upload_open = false;
                                break;
                            }
                            Ok(data) => {
                                if remote.write_all(&data).is_err() {
                                    // 远端不再收：下行可能还有尾巴，继续读完再退出。
                                    upload_open = false;
                                    break;
                                }
                            }
                            Err(std::sync::mpsc::TryRecvError::Empty) => break,
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                upload_open = false;
                                break;
                            }
                        }
                    }
                }
                // ② 下行：最多 `DOWN_POLL` 就返回，循环回到 ① —— 这就是「响应粒度」。
                match remote.read(&mut down) {
                    Ok(0) => break,
                    Ok(read) => {
                        shared.down.fetch_add(read as u64, Ordering::Relaxed);
                        if client.write_all(&down[..read]).is_err() {
                            broken = true;
                        }
                    }
                    Err(ref e) if is_read_pending(e) => {}
                    Err(_) => broken = true,
                }
            }
            let _ = client.shutdown(Shutdown::Both);
            if let Some(handle) = upload {
                let _ = handle.join();
            }
            Ok(())
        }
    }
}

/// 「这次读没读到东西，但连接没坏」—— 空转一轮再看。
fn is_read_pending(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

/// 一个方向的全双工拷贝：读到 EOF / 出错就收摊。
fn upload_loop(mut from: TcpStream, to: &mut BoxStream, shared: &Shared) {
    let mut chunk = vec![0u8; 16 * 1024];
    loop {
        match from.read(&mut chunk) {
            Ok(0) => return,
            Ok(read) => {
                shared.up.fetch_add(read as u64, Ordering::Relaxed);
                if to.write_all(&chunk[..read]).is_err() {
                    return;
                }
            }
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        }
    }
}

/// 下行半场：远端 → 客户端，直到 EOF / 客户端写失败。
fn download_loop(client: &mut TcpStream, from: &mut BoxStream, shared: &Shared) {
    let mut chunk = vec![0u8; 16 * 1024];
    loop {
        match from.read(&mut chunk) {
            Ok(0) => return,
            Ok(read) => {
                shared.down.fetch_add(read as u64, Ordering::Relaxed);
                if client.write_all(&chunk[..read]).is_err() {
                    return;
                }
            }
            Err(ref e) if is_read_pending(e) => continue,
            Err(_) => return,
        }
    }
}

fn read_exact(stream: &mut TcpStream, buffer: &mut [u8]) -> io::Result<()> {
    stream.read_exact(buffer)
}

/// 把「域名:端口」解析成 Target（HTTP CONNECT 的 authority 形态）。
#[cfg(test)]
pub fn target_from_authority(text: &str) -> Result<Target, String> {
    parse_authority(text)
}

/// 纯函数：SOCKS5 地址类型 + 值 → Target（单测用）。
#[cfg(test)]
pub fn socks_target_from_parts(atyp: u8, bytes: &[u8], port: u16) -> Result<Target, String> {
    let host = match atyp {
        0x01 if bytes.len() == 4 => {
            IpAddr::V4(Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]))
        }
        0x03 if !bytes.is_empty() => {
            return Ok(Target {
                host: String::from_utf8_lossy(bytes).to_string(),
                port,
            })
        }
        0x04 if bytes.len() == 16 => {
            let mut octets = [0u8; 16];
            octets.copy_from_slice(bytes);
            IpAddr::V6(Ipv6Addr::from(octets))
        }
        _ => return Err("SOCKS5 地址非法".to_string()),
    };
    Ok(Target {
        host: host.to_string(),
        port,
    })
}

/// 引擎是否在跑（`udp.rs` 用）。
#[allow(dead_code)] // 保留给「引擎是否在跑」的只读查询；当前调用方直接用 Shared 状态。
pub fn engine_alive(shared: &Shared) -> bool {
    shared.alive.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize};
    use std::sync::Arc;

    fn shared_direct_only() -> Arc<Shared> {
        Arc::new(Shared {
            nodes: Vec::new(),
            rules: Vec::new(),
            active: AtomicUsize::new(0),
            alive: AtomicBool::new(true),
            mode: AtomicU8::new(0),
            sources: Vec::new(),
            fallback_proxy: true,
            up: AtomicU64::new(0),
            down: AtomicU64::new(0),
            geoip: None,
        })
    }

    /// 本地 echo 服务：读 4 字节原样回写（测试用）。
    fn spawn_echo() -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buffer = [0u8; 4];
                if stream.read_exact(&mut buffer).is_ok() {
                    let _ = stream.write_all(&buffer);
                }
            }
        });
        addr
    }

    fn spawn_proxy() -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let shared = shared_direct_only();
        thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                handle_client(stream, shared);
            }
        });
        addr
    }

    /// P1-18：连接名额满员时「之后再来的连接直接拿不到名额」，并且名额在退出路径
    /// 上一定会归还（包括 panic 展开），不会越用越少。
    ///
    /// 断言对象是**测试自己的** `AtomicUsize`（`acquire_on`），不碰进程级计数器 ——
    /// 否则并行的其它代理测试会插队改 `ACTIVE_CONNECTIONS`，让这条测试间歇性失败。
    #[test]
    fn connection_slots_cap_and_always_release() {
        const TEST_CAP: usize = 8;
        let counter = AtomicUsize::new(0);
        let mut held = Vec::new();
        for _ in 0..TEST_CAP {
            match ConnectionSlot::acquire_on(&counter, TEST_CAP) {
                Some(slot) => held.push(slot),
                None => break,
            }
        }
        assert_eq!(
            counter.load(Ordering::Acquire),
            TEST_CAP,
            "应能占满全部名额"
        );
        assert!(
            ConnectionSlot::acquire_on(&counter, TEST_CAP).is_none(),
            "满员后必须拒绝新连接，而不是继续 spawn 线程"
        );

        // 正常路径：全部归还。
        drop(held);
        assert_eq!(counter.load(Ordering::Acquire), 0);

        // panic 展开路径：守卫在栈展开时同样归还。
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _slot = ConnectionSlot::acquire_on(&counter, TEST_CAP).expect("应能拿到名额");
            panic!("模拟连接处理里 panic");
        }));
        assert_eq!(
            counter.load(Ordering::Acquire),
            0,
            "panic 后名额必须归还，否则连接上限会永久缩水"
        );

        // 生产上限仍然走 MAX_CONNECTIONS（同一个实现，只是 cap 不同）。
        let only_one = ConnectionSlot::acquire_on(&counter, 1);
        assert!(only_one.is_some(), "cap = 1 时应能拿到第一个名额");
        assert!(
            ConnectionSlot::acquire_on(&counter, 1).is_none(),
            "cap = 1 时第二个名额必须被拒"
        );
        drop(only_one);
        assert_eq!(counter.load(Ordering::Acquire), 0);
    }

    #[test]
    fn absolute_uri_is_split_into_authority_and_path() {        let url = url::Url::parse("http://example.com:8080/a/b?c=1").unwrap();
        assert_eq!(url.host_str().unwrap(), "example.com");
        assert_eq!(url.port_or_known_default().unwrap(), 8080);
        assert_eq!(url.path(), "/a/b");
        assert_eq!(url.query(), Some("c=1"));
    }

    #[test]
    fn authority_parsing_handles_ipv6_and_default_port() {
        assert_eq!(
            target_from_authority("[::1]:8443").unwrap(),
            Target {
                host: "::1".to_string(),
                port: 8443
            }
        );
        assert_eq!(
            target_from_authority("example.com").unwrap(),
            Target {
                host: "example.com".to_string(),
                port: 443
            }
        );
    }

    #[test]
    fn socks_target_parts_cover_three_address_types() {
        assert_eq!(
            socks_target_from_parts(0x01, &[1, 2, 3, 4], 80).unwrap(),
            Target {
                host: "1.2.3.4".to_string(),
                port: 80
            }
        );
        assert_eq!(
            socks_target_from_parts(0x03, b"example.com", 443).unwrap(),
            Target {
                host: "example.com".to_string(),
                port: 443
            }
        );
        assert!(socks_target_from_parts(0x04, &[0u8; 16], 80).is_ok());
    }

    #[test]
    fn read_timeout_on_boxed_stream_reaches_the_socket() {
        // `pipe` 靠 `Box<dyn Stream>` 的 `set_read_timeout` 把下行阻塞读切成小片。
        // 这条必须真的作用到底层 socket 上，否则透传会退化成永久阻塞（上行永远搬不出去）。
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        let mut stream: BoxStream = Box::new(client);
        stream
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let started = std::time::Instant::now();
        let mut buffer = [0u8; 1];
        let error = stream.read(&mut buffer).unwrap_err();
        assert!(
            error.kind() == io::ErrorKind::TimedOut || error.kind() == io::ErrorKind::WouldBlock,
            "读超时没有生效：{error:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn socks5_end_to_end_in_direct_mode() {
        let echo = spawn_echo();
        let proxy = spawn_proxy();
        let mut client = TcpStream::connect(proxy).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        // greeting
        client.write_all(&[0x05, 0x01, 0x00]).unwrap();
        let mut reply = [0u8; 2];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(reply, [0x05, 0x00]);
        // CONNECT 127.0.0.1:<echo>
        let mut request = vec![0x05, 0x01, 0x00, 0x01];
        request.extend_from_slice(&[127, 0, 0, 1]);
        request.extend_from_slice(&echo.port().to_be_bytes());
        client.write_all(&request).unwrap();
        let mut reply = [0u8; 10];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(reply[0], 0x05);
        assert_eq!(reply[1], 0x00);
        // 透传
        client.write_all(b"ping").unwrap();
        let mut out = [0u8; 4];
        client.read_exact(&mut out).unwrap();
        assert_eq!(&out, b"ping");
    }

    #[test]
    fn http_connect_end_to_end_in_direct_mode() {
        let echo = spawn_echo();
        let proxy = spawn_proxy();
        let mut client = TcpStream::connect(proxy).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let request = format!(
            "CONNECT 127.0.0.1:{} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            echo.port()
        );
        client.write_all(request.as_bytes()).unwrap();
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 256];
        loop {
            let read = client.read(&mut chunk).unwrap();
            buffer.extend_from_slice(&chunk[..read]);
            if buffer.windows(4).any(|w| w == b"\r\n\r\n") {
                assert!(String::from_utf8_lossy(&buffer).contains("200"));
                break;
            }
        }
        client.write_all(b"ping").unwrap();
        let mut out = [0u8; 4];
        client.read_exact(&mut out).unwrap();
        assert_eq!(&out, b"ping");
    }

    /// P0-8：`REJECT` 规则必须真的拒连（SOCKS5 回 `0x02`），不能退化成「走节点」。
    ///
    /// 旧实现把 `Rule { proxy: bool }` 的 `REJECT` 当 `proxy = true`，于是被广告规则
    /// 拦下的域名反而被送进节点 —— 既没拦住又多绕一圈。
    #[test]
    fn a_reject_rule_answers_0x02_instead_of_dialling() {
        let rules = crate::native_proxy::rules::parse_rule("DOMAIN-SUFFIX,blocked.example,REJECT")
            .into_iter()
            .collect::<Vec<_>>();
        let shared = std::sync::Arc::new(Shared {
            nodes: Vec::new(),
            rules,
            active: AtomicUsize::new(0),
            alive: AtomicBool::new(true),
            mode: AtomicU8::new(crate::native_proxy::Mode::Rule.code()),
            sources: Vec::new(),
            fallback_proxy: true,
            up: AtomicU64::new(0),
            down: AtomicU64::new(0),
            geoip: None,
        });
        // 路由判定必须先说「拒绝」。
        assert_eq!(
            shared.decide_route("ads.blocked.example", None).0,
            crate::native_proxy::Route::Rejected
        );

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server_shared = std::sync::Arc::clone(&shared);
        thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                handle_client(stream, server_shared);
            }
        });

        let mut client = TcpStream::connect(addr).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client.write_all(&[0x05, 0x01, 0x00]).unwrap();
        let mut method = [0u8; 2];
        client.read_exact(&mut method).unwrap();
        assert_eq!(method, [0x05, 0x00]);
        let host = b"ads.blocked.example";
        let mut request = vec![0x05, 0x01, 0x00, 0x03, host.len() as u8];
        request.extend_from_slice(host);
        request.extend_from_slice(&443u16.to_be_bytes());
        client.write_all(&request).unwrap();
        let mut reply = [0u8; 10];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(reply[0], 0x05);
        assert_eq!(
            reply[1], 0x02,
            "REJECT 规则必须回 0x02（connection not allowed by ruleset），实际 0x{:02x}",
            reply[1]
        );
    }

    /// P0-1 回归：256 KiB 下行业务必须在 500 ms 内传完。
    ///
    /// 覆盖两条透传路径：直连（`TcpStream`，可拆分 ⇒ 全双工两个线程）与不可拆分的
    /// 包装流（`OpaqueStream`，走 `try_recv` + 20 ms 轮询）。旧实现用
    /// `recv_timeout(30s)` 驱动下行，这条测试在旧代码上会挂到超时（每个 16 KiB
    /// 块都要等 30s）。
    #[test]
    fn large_downlink_completes_in_under_half_a_second() {
        const TOTAL: usize = 256 * 1024;
        let payload: Vec<u8> = (0..TOTAL).map(|index| (index % 251) as u8).collect();

        for transparent in [false, true] {
            let data = payload.clone();
            // 服务端：只写，不读，写完整段后关连接。
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let remote_addr = listener.local_addr().unwrap();
            let server = thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket.write_all(&data).unwrap();
                let _ = socket.shutdown(Shutdown::Both);
            });

            // 代理端：一对 loopback TCP，`client` 由测试读，`proxy_side` 交给 `pipe`。
            let proxy_side_listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let proxy_addr = proxy_side_listener.local_addr().unwrap();
            let remote = TcpStream::connect(remote_addr).unwrap();
            let shared = shared_direct_only();
            let pipe_thread = thread::spawn(move || {
                let (mut proxy_side, _) = proxy_side_listener.accept().unwrap();
                let remote: BoxStream = if transparent {
                    Box::new(OpaqueStream { inner: remote })
                } else {
                    Box::new(remote)
                };
                let _ = pipe(&mut proxy_side, remote, Vec::new(), shared);
            });

            let mut client = TcpStream::connect(proxy_addr).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let started = std::time::Instant::now();
            let mut received = Vec::with_capacity(TOTAL);
            let mut chunk = [0u8; 16 * 1024];
            while received.len() < TOTAL {
                match client.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => received.extend_from_slice(&chunk[..read]),
                    Err(ref e) if is_read_pending(e) => continue,
                    Err(e) => panic!("读取下行失败：{e}"),
                }
            }
            let elapsed = started.elapsed();
            assert_eq!(received.len(), TOTAL, "下行字节数不对（transparent={transparent}）");
            assert_eq!(received, payload, "下行内容必须完整（transparent={transparent}）");
            assert!(
                elapsed < Duration::from_millis(500),
                "256 KiB 下行用了 {elapsed:?}，超过 500 ms（transparent={transparent}）"
            );
            drop(client);
            let _ = pipe_thread.join();
            let _ = server.join();
        }
    }

    /// 只暴露 `Stream` 默认实现的包装流：模拟 TLS / 协议包装（不可拆分、不设超时）。
    struct OpaqueStream {
        inner: TcpStream,
    }

    impl Read for OpaqueStream {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            self.inner.read(out)
        }
    }

    impl Write for OpaqueStream {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.inner.write(data)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }

    impl transport::Stream for OpaqueStream {}

    #[test]
    fn unsupported_socks_command_gets_0x07() {
        let proxy = spawn_proxy();
        let mut client = TcpStream::connect(proxy).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client.write_all(&[0x05, 0x01, 0x00]).unwrap();
        let mut reply = [0u8; 2];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(reply, [0x05, 0x00]);
        // CMD = BIND (0x02) 不支持
        let mut request = vec![0x05, 0x02, 0x00, 0x01];
        request.extend_from_slice(&[127, 0, 0, 1]);
        request.extend_from_slice(&80u16.to_be_bytes());
        client.write_all(&request).unwrap();
        let mut reply = [0u8; 10];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(reply[1], 0x07);
    }
}
