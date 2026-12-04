//! 传输层：TCP / TLS / WebSocket（重建 v1 `native_proxy/transport.rs` 的子集）。
//!
//! 与 v1 的分工一致：本文件只管「把一条字节流接到节点上」，协议握手在
//! `trojan.rs` / `vless.rs` / `ss.rs` 里。
//!
//! **本版已重建**：TCP、TLS（native-tls / Windows schannel，支持自定义根证书
//! `ca` = PEM 追加到系统根证书之外）、WebSocket（RFC 6455 客户端，
//! 带掩码与 ping/pong）、HTTP 混淆（`network: http`：发一个普通 HTTP 请求，收到 200
//! 之后整条连接变裸字节流）。
//! **本版未重建（如实返回原因）**：HTTP/2 / gRPC / XHTTP（`h2tunnel.rs`）、
//! REALITY（需要自写 TLS 1.3，`reality.rs`）。

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use base64::Engine as _;

use super::{HttpOptions, Node, TlsOptions, WsOptions};

/// 引擎内部统一用「可读可写的字节流」；TLS / WS / 协议包装都实现它。
///
/// `set_read_timeout` 是透传阶段的关键：std 的阻塞 socket 没有 select，而上下行共用
/// 同一个（TLS 状态下不可拆分的）流对象。**必须设在真正被读的那个对象上** ——
/// 实测（Windows）：给 `try_clone()` 出来的副本设 SO_RCVTIMEO，对原句柄的读不生效。
pub trait Stream: Read + Write + Send {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        let _ = timeout;
        Ok(())
    }

    /// 「读侧 / 写侧能不能拆成两个独立句柄」—— 透传能不能做到**真全双工**取决于它。
    ///
    /// 裸 `TcpStream` 可以（`try_clone` 得到指向同一 socket 的第二个句柄，读写互不阻塞）；
    /// TLS / 协议包装 / WS 帧层都**不能**（它们有共享的加解密与帧状态，拆开会串数据）。
    /// 默认 `None`，只有确实安全的类型才覆盖。
    fn try_clone_stream(&self) -> Option<BoxStream> {
        None
    }

    /// 半关闭写侧（默认不做：包装流的写侧不是 socket 本身）。
    fn shutdown_write(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Stream for TcpStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_read_timeout(self, timeout)
    }

    fn try_clone_stream(&self) -> Option<BoxStream> {
        TcpStream::try_clone(self)
            .ok()
            .map(|stream| Box::new(stream) as BoxStream)
    }

    /// 半关闭写侧：上行方向结束后让远端看到 EOF，同时保留读侧继续收尾巴。
    ///
    /// 只有「写侧就是 socket 本身」的流才允许；TLS / WS 一旦 shut 写侧就整条废了。
    fn shutdown_write(&mut self) -> io::Result<()> {
        self.shutdown(Shutdown::Write)
    }
}

impl Stream for native_tls::TlsStream<BoxStream> {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.get_ref().set_read_timeout(timeout)
    }
}

pub type BoxStream = Box<dyn Stream>;

/// 拨号超时（v1 是 12s；这里保持同量级，失败要**快速**而不是挂死）。
pub const DIAL_TIMEOUT: Duration = Duration::from_secs(12);

/// 握手阶段（TLS / WS / HTTP / REALITY）的读超时上限。
///
/// 拨号成功后**必须**给每一层握手一个上限（P1）：对端接受 TCP 之后不再回一个字节
/// （黑洞 / 中间设备拦 TLS）时，阻塞读会一直挂着 —— 面板上表现为「连接中」永远转，
/// 而 `DIAL_TIMEOUT` 只覆盖 connect 本身。握手完成后由 [`connect_transport`] 清掉。
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

pub fn connect_tcp(host: &str, port: u16, timeout: Duration) -> io::Result<TcpStream> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "没有可用地址");
    for addr in dial_addresses(host, port)? {
        // TUN 接管路由时必须先把 socket 钉到物理网卡再 connect（见 `connect_tcp_outbound`）。
        // TUN 没开时走标准 `connect_timeout`：那条路径经过长期验证，不能因为多了个
        // 可选功能就把它换掉（自造 socket 一旦行为有偏差，普通代理会整体失灵）。
        match connect_tcp_auto(addr, timeout) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                let _ = stream.set_read_timeout(None);
                let _ = stream.set_write_timeout(None);
                return Ok(stream);
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// 拨号地址列表。
///
/// TUN 接管后**不能**用 `to_socket_addrs()`：系统 DNS 已被我们改成 `198.18.0.2`，
/// 拿去拨号的会是 `198.18.x.x` 这种假地址 —— 直连的路由会打到不存在的目标，拨节点
/// 等于把节点域名指回自己的 TUN。所以这里走 [`tun_win::resolve_ipv4_direct`]，
/// 直接问真实上游。TUN 没开时行为与原来**逐字一致**。
fn dial_addresses(host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    #[cfg(windows)]
    if super::tun_win::is_tun_active() {
        if host.parse::<std::net::IpAddr>().is_ok() {
            // 已经是字面 IP：交给标准路径（该带方括号的会正常处理）。
            return Ok((host, port).to_socket_addrs()?.collect());
        }
        let addresses = super::tun_win::resolve_ipv4_direct(host).map_err(|reason| {
            io::Error::new(io::ErrorKind::NotFound, format!("解析 {host} 失败：{reason}"))
        })?;
        if addresses.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{host} 没有可用地址"),
            ));
        }
        return Ok(addresses
            .into_iter()
            .map(|address| SocketAddr::from((address, port)))
            .collect());
    }
    Ok((host, port).to_socket_addrs()?.collect())
}

/// 按「TUN 是否接管路由」二选一：
///   · TUN 未开启 → 标准 [`TcpStream::connect_timeout`]（久经验证，零行为变化）；
///   · TUN 已开启 → [`connect_tcp_outbound`]（先钉物理网卡再 connect，防环路）。
///
/// 这个分叉是**必须**的：TUN 关闭时绝不能用自造 socket 替换标准路径。
fn connect_tcp_auto(addr: SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
    #[cfg(windows)]
    if super::tun_win::is_tun_active() {
        return connect_tcp_outbound(addr, timeout);
    }
    TcpStream::connect_timeout(&addr, timeout)
}

#[cfg(test)]
mod outbound_tests {
    use super::*;
    use std::io::{Read, Write};

    /// 自造 socket 的那条路必须和标准路径**行为一致**：连得上、能收发。
    ///
    /// 这条测试直接钉住 `connect_tcp_outbound`（不依赖 TUN 是否开启），因为它的最大
    /// 风险是「自造 socket 与 std 的 socket 语义不同」。
    #[test]
    #[cfg(windows)]
    fn the_outbound_socket_path_connects_and_transfers_data() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑本地端口");
        let addr = listener.local_addr().expect("读端口");
        let worker = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buffer = [0u8; 4];
                if stream.read_exact(&mut buffer).is_ok() {
                    let _ = stream.write_all(&buffer);
                }
            }
        });
        let mut stream = connect_tcp_outbound(addr, Duration::from_secs(3)).expect("必须连得上");
        stream.write_all(b"ping").expect("必须写得进去");
        let mut out = [0u8; 4];
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("设读超时");
        stream.read_exact(&mut out).expect("必须读回来");
        assert_eq!(&out, b"ping");
        let _ = worker.join();
    }

    /// TUN 关闭时 `connect_tcp` 必须走标准路径（不用自造 socket）。
    #[test]
    fn the_standard_path_is_used_when_tun_is_off() {
        #[cfg(windows)]
        {
            super::super::tun_win::disarm_outbound();
            assert!(!super::super::tun_win::is_tun_active());
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑本地端口");
        let addr = listener.local_addr().expect("读端口");
        let connected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&connected);
        let worker = std::thread::spawn(move || {
            if listener.accept().is_ok() {
                flag.store(true, std::sync::atomic::Ordering::Release);
            }
        });
        let stream = connect_tcp("127.0.0.1", addr.port(), Duration::from_secs(3))
            .expect("标准路径必须连得上");
        assert!(stream.set_nodelay(true).is_ok());
        drop(stream);
        let _ = worker.join();
        assert!(connected.load(std::sync::atomic::Ordering::Acquire), "对端必须接受连接");
    }
}

/// TUN 在接管路由时拨号：**先把 socket 钉到物理网卡，再 connect**。
///
/// 为什么不能「先连再钉」：`connect` 一旦发出去，内核就已经按当时的路由表选了出口 —
/// TUN 的 `0.0.0.0/1` 路由会把这条连接直接送回我们自己的 TUN，代理就把包喂给自己了。
/// 所以顺序必须是 create → `IP_UNICAST_IF` → connect，三件事不能拆开。
///
/// 只处理 IPv4（`IP_UNICAST_IF` 是 v4 选项）；IPv6 目的地与「TUN 未开启」都走普通
/// 路径，行为与 [`connect_tcp`] 完全一致。
#[cfg(windows)]
fn connect_tcp_outbound(addr: SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
    use std::os::windows::io::FromRawSocket;
    use windows::Win32::Networking::WinSock::{
        connect, getsockopt, WSAGetLastError, WSAPoll, WSASocketW, WSAPOLLFD, AF_INET,
        INVALID_SOCKET, IPPROTO_TCP, POLLWRNORM, SOCKADDR, SOCKADDR_IN, SOL_SOCKET, SO_ERROR,
        SOCK_STREAM, WSAEWOULDBLOCK,
    };

    let SocketAddr::V4(v4) = addr else {
        return TcpStream::connect_timeout(&addr, timeout);
    };
    // `WSA_FLAG_OVERLAPPED`（0x1）是**必须**的：std 在 Windows 上建的 socket 全部带
    // 这个标志，交回来的句柄没有它时 `try_clone` / 后续阻塞读会表现异常
    // （实测：握手正常，透传阶段读超时）。
    const WSA_FLAG_OVERLAPPED: u32 = 0x01;
    let socket = unsafe {
        WSASocketW(
            AF_INET.0 as i32,
            SOCK_STREAM.0,
            IPPROTO_TCP.0,
            None,
            0,
            WSA_FLAG_OVERLAPPED,
        )
    }
    .map_err(|e| io::Error::other(format!("创建 socket 失败：{e}")))?;
    if socket == INVALID_SOCKET {
        return Err(io::Error::other("创建 socket 失败：句柄无效"));
    }
    // 句柄从这里交给 `TcpStream`，所有失败路径都由它的 `Drop` 负责关闭。
    let stream = unsafe {
        TcpStream::from_raw_socket(socket.0 as std::os::windows::io::RawSocket)
    };

    // 关键的一步：先绑物理出口（TUN 没开时这是空操作）。
    super::tun_win::bind_outbound_ipv4_socket(socket.0 as usize);

    stream.set_nonblocking(true)?;
    let mut raw = SOCKADDR_IN {
        sin_family: AF_INET,
        sin_port: v4.port().to_be(),
        ..Default::default()
    };
    // `S_addr` 的**内存字节序**必须就是点分顺序（网络序）。用 `from_ne_bytes`：它保证
    // 把八位组按原顺序摆进内存；用 `from_be_bytes` 会得到 `1.0.0.127`（实测踩过）。
    raw.sin_addr.S_un.S_addr = u32::from_ne_bytes(v4.ip().octets());
    // SAFETY：`SOCKADDR` 与 `SOCKADDR_IN` 前 2 字节都是家族字段，winsock 只按族
    // 解释后续字节，`namelen` 给出准确长度。
    let sockaddr = unsafe { std::mem::transmute::<SOCKADDR_IN, SOCKADDR>(raw) };
    let len = std::mem::size_of::<SOCKADDR_IN>() as i32;
    let rc = unsafe { connect(socket, &sockaddr, len) };
    if rc != 0 {
        let code = unsafe { WSAGetLastError() };
        // 非阻塞 connect：`WSAEWOULDBLOCK` 是「正在路上」，等它可写。
        if code != WSAEWOULDBLOCK {
            return Err(io::Error::other(format!("connect 立即失败（WSA {code:?}）")));
        }
    }

    // 等可写（成功与失败都会在可写上体现），再用 `SO_ERROR` 取真实结果。
    let mut poll = WSAPOLLFD {
        fd: socket,
        events: POLLWRNORM,
        revents: POLLWRNORM,
    };
    let millis = timeout.as_millis().min(i32::MAX as u128) as i32;
    let ready = unsafe { WSAPoll(&raw mut poll, 1, millis) };
    match ready {
        0 => return Err(io::Error::new(io::ErrorKind::TimedOut, "connect 超时")),
        n if n > 0 => {}
        _ => return Err(io::Error::last_os_error()),
    }
    let mut so_error = 0i32;
    let mut so_len = std::mem::size_of::<i32>() as i32;
    let ok = unsafe {
        getsockopt(
            socket,
            SOL_SOCKET,
            SO_ERROR,
            windows::core::PSTR((&raw mut so_error).cast()),
            &raw mut so_len,
        )
    };
    if ok != 0 {
        return Err(io::Error::last_os_error());
    }
    if so_error != 0 {
        return Err(io::Error::other(format!("connect 失败（WSA {so_error}）")));
    }
    stream.set_nonblocking(false)?;
    let _ = stream.set_nodelay(true);
    // std 在 Windows 上建的 socket 都带 `WSA_FLAG_OVERLAPPED`，交回来的句柄也必须带上：
    // 非阻塞 → 阻塞 的切换不会重置它，但这里显式记录一次，便于日后排查。
    Ok(stream)
}

#[cfg(not(windows))]
fn connect_tcp_outbound(addr: SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
    TcpStream::connect_timeout(&addr, timeout)
}

/// 包一层 TLS。`allow_insecure` 同时放宽证书链与主机名（v1 `skip-cert-verify` 同口径）。
pub fn wrap_tls(
    inner: BoxStream,
    options: &TlsOptions,
    default_host: &str,
) -> Result<BoxStream, String> {
    if !options.enabled {
        return Ok(inner);
    }
    let mut builder = native_tls::TlsConnector::builder();
    if options.allow_insecure {
        builder.danger_accept_invalid_certs(true);
        builder.danger_accept_invalid_hostnames(true);
    }
    if !options.alpn.is_empty() {
        // 只有 `alpn` feature 才有这把口子（Cargo.toml 已开）；Windows 的 schannel 后端支持它。
        let protocols: Vec<&str> = options.alpn.iter().map(String::as_str).collect();
        builder.request_alpns(&protocols);
    }
    if !options.ca.trim().is_empty() {
        let blocks = pem_blocks(&options.ca);
        if blocks.is_empty() {
            return Err("自定义根证书解析失败（没找到 CERTIFICATE 块）".to_string());
        }
        for block in blocks {
            match native_tls::Certificate::from_pem(block.as_bytes()) {
                Ok(cert) => {
                    builder.add_root_certificate(cert);
                }
                Err(e) => {
                    // 原始错误只进日志，界面上只说人话（§禁用 59）。
                    eprintln!("[lunac-proxy] 自定义根证书解析失败：{e}");
                    return Err("自定义根证书解析失败（PEM 格式不对）".to_string());
                }
            }
        }
    }
    let connector = builder
        .build()
        .map_err(|e| format!("TLS 初始化失败：{e}"))?;
    let server_name = if options.sni.trim().is_empty() {
        default_host
    } else {
        options.sni.trim()
    };
    let stream = connector.connect(server_name, inner).map_err(|e| match e {
        // `HandshakeError<S>` 的 Display 要求 `S: Debug`，而 `Box<dyn Stream>` 不是 Debug；
        // 这里按变体手工取消息，避免为了格式化给整条流加 Debug 约束。
        native_tls::HandshakeError::Failure(e) => format!("TLS 握手失败：{e}"),
        native_tls::HandshakeError::WouldBlock(_) => "TLS 握手未完成（底层流不可读）".to_string(),
    })?;
    Ok(Box::new(stream))
}

/// 从一段文本里切出所有 `-----BEGIN CERTIFICATE----- … -----END CERTIFICATE-----` 块。
///
/// Clash 的 `ca-str` / 分享链接的 `ca=` 允许把多张证书首尾相接贴在一起，
/// `native_tls::Certificate::from_pem` 一次只吃一张，所以先切开。
fn pem_blocks(text: &str) -> Vec<String> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(BEGIN) {
        let after = &rest[start + BEGIN.len()..];
        let Some(end) = after.find(END) else { break };
        out.push(format!("{BEGIN}\n{}{END}\n", &after[..end]));
        rest = &after[end + END.len()..];
    }
    out
}

/// 在已有流上做 WebSocket 客户端握手，返回按帧收发的包装。
pub fn connect_ws(
    mut inner: BoxStream,
    ws: &WsOptions,
    server: &str,
    port: u16,
) -> Result<WsTunnel, String> {
    let mut key_bytes = [0u8; 16];
    getrandom::getrandom(&mut key_bytes).map_err(|_| "生成 WebSocket key 失败".to_string())?;
    let key = base64::engine::general_purpose::STANDARD.encode(key_bytes);
    let path = if ws.path.trim().is_empty() {
        "/"
    } else {
        ws.path.trim()
    };
    let host = if ws.host.trim().is_empty() {
        if port == 80 || port == 443 {
            super::strip_brackets(server).to_string()
        } else {
            // IPv6 必须带方括号，否则 `Host:` 里的主机与端口分不开（P1）。
            super::authority(server, port)
        }
    } else {
        ws.host.trim().to_string()
    };
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    inner
        .write_all(request.as_bytes())
        .map_err(|e| format!("WebSocket 握手发送失败：{e}"))?;
    // 读响应头（上限 32KB，防止坏服务端把我们读到天荒地老）。
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        if let Some(pos) = find_header_end(&buffer) {
            let head = String::from_utf8_lossy(&buffer[..pos]).to_string();
            let status_ok = head
                .lines()
                .next()
                .map(|line| line.contains(" 101"))
                .unwrap_or(false);
            if !status_ok {
                return Err(format!(
                    "WebSocket 握手失败：{}",
                    head.lines().next().unwrap_or("没有状态行")
                ));
            }
            let rest = buffer.split_off(pos);
            return Ok(WsTunnel {
                inner,
                read_buffer: rest,
                payload: Vec::new(),
                closed: false,
            });
        }
        if buffer.len() > 32 * 1024 {
            return Err("WebSocket 握手响应头过大".to_string());
        }
        let read = inner
            .read(&mut chunk)
            .map_err(|e| format!("WebSocket 握手读取失败：{e}"))?;
        if read == 0 {
            return Err("WebSocket 握手时对端关闭".to_string());
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

/// 在已有流上做 HTTP 混淆握手：发请求 → 读掉响应头（必须 200）→ 之后就是裸字节流。
pub fn connect_http(
    mut inner: BoxStream,
    http: &HttpOptions,
    server: &str,
    port: u16,
) -> Result<HttpTunnel, String> {
    let method = if http.method.trim().is_empty() {
        "GET"
    } else {
        http.method.trim()
    };
    let path = if http.path.trim().is_empty() {
        "/"
    } else {
        http.path.trim()
    };
    let host = if http.host.trim().is_empty() {
        if port == 80 || port == 443 {
            super::strip_brackets(server).to_string()
        } else {
            super::authority(server, port)
        }
    } else {
        http.host.trim().to_string()
    };
    let request =
        format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: keep-alive\r\n\r\n");
    inner
        .write_all(request.as_bytes())
        .map_err(|e| format!("HTTP 混淆请求发送失败：{e}"))?;
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        if let Some(pos) = find_header_end(&buffer) {
            let head = String::from_utf8_lossy(&buffer[..pos]).to_string();
            let first = head.lines().next().unwrap_or("没有状态行");
            // `HTTP/1.1 200 OK` / `HTTP/1.1 200`：按状态码判，不按原因短语判。
            let ok = first
                .split_whitespace()
                .nth(1)
                .map(|code| code == "200")
                .unwrap_or(false);
            if !ok {
                return Err(format!("HTTP 混淆握手失败：{first}"));
            }
            let rest = buffer.split_off(pos);
            return Ok(HttpTunnel {
                inner,
                read_buffer: rest,
            });
        }
        if buffer.len() > 32 * 1024 {
            return Err("HTTP 混淆响应头过大".to_string());
        }
        let read = inner
            .read(&mut chunk)
            .map_err(|e| format!("HTTP 混淆握手读取失败：{e}"))?;
        if read == 0 {
            return Err("HTTP 混淆握手时对端关闭".to_string());
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

/// HTTP 混淆之后的裸流：只会多一段「响应头之后已经读到的字节」。
pub struct HttpTunnel {
    inner: BoxStream,
    read_buffer: Vec<u8>,
}

impl Read for HttpTunnel {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if !self.read_buffer.is_empty() {
            let count = out.len().min(self.read_buffer.len());
            out[..count].copy_from_slice(&self.read_buffer[..count]);
            self.read_buffer.drain(..count);
            return Ok(count);
        }
        self.inner.read(out)
    }
}

impl Write for HttpTunnel {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.inner.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl Stream for HttpTunnel {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.inner.set_read_timeout(timeout)
    }
}

/// 按需建立节点的传输层（TCP → TLS → WS / HTTP 混淆）。协议握手由调用方继续。
pub fn connect_transport(node: &Node) -> Result<BoxStream, String> {
    // REALITY 只能配裸 TCP（上游也没有 ws / h2 over REALITY 这种组合）。
    if node.reality.is_some() && (node.ws.is_some() || node.http.is_some() || node.extra.is_some())
    {
        return Err("REALITY 只支持裸 TCP（不能与 ws / http / h2 叠用）".to_string());
    }
    // HTTP/2 系传输（h2 / grpc）不是「套在阻塞 socket 上的一层」，必须整条走异步栈。
    if let Some(extra) = &node.extra {
        if node.ws.is_some() || node.http.is_some() {
            return Err(format!(
                "节点同时声明了 {} 与 ws / http 传输（只允许一种）",
                extra.kind()
            ));
        }
        return super::h2tunnel::connect(node, extra);
    }
    let tcp = connect_tcp(&node.server, node.port, DIAL_TIMEOUT)
        .map_err(|e| format!("连接节点 {}:{} 失败：{e}", node.server, node.port))?;
    // 握手阶段统一设读超时（P1）：TLS / WS / HTTP / REALITY 任一层的对端如果只是
    // 「接了 TCP 却不说话」，阻塞读会永久挂起。整条传输建立完成后由下面清掉。
    let _ = tcp.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
    let stream: BoxStream = Box::new(tcp);
    // REALITY：**替换** TLS 层（不是叠加）—— 它自己要把认证写进 ClientHello。
    if node.reality.is_some() {
        let stream = super::reality::connect(stream, node)?;
        let _ = stream.set_read_timeout(None);
        return Ok(stream);
    }
    let stream = wrap_tls(stream, &node.tls, &node.server)?;
    if node.ws.is_some() && node.http.is_some() {
        return Err("节点同时声明了 ws 与 http 两种传输（只允许一种）".to_string());
    }
    if let Some(ws) = &node.ws {
        let tunnel = connect_ws(stream, ws, &node.server, node.port)?;
        let _ = tunnel.set_read_timeout(None);
        return Ok(Box::new(tunnel));
    }
    if let Some(http) = &node.http {
        let tunnel = connect_http(stream, http, &node.server, node.port)?;
        let _ = tunnel.set_read_timeout(None);
        return Ok(Box::new(tunnel));
    }
    let _ = stream.set_read_timeout(None);
    Ok(stream)
}

/// WebSocket 单帧载荷上限（16 MiB）。
///
/// 帧头里的长度是**对端说了算**的：旧实现直接 `offset + length` 与 `Vec::with_capacity`
/// 一起用，一个 `0x7FFFFFFFFFFFFFFF` 就能让 `offset + length` 整数溢出、或让分配直接
/// OOM/panic（P1）。超过上限一律当协议错误断开。
const WS_MAX_FRAME: u64 = 16 * 1024 * 1024;

/// 读缓冲上限：帧数据收齐之前最多攒这么多（超过即判对端不守协议）。
const WS_MAX_BUFFER: usize = WS_MAX_FRAME as usize + 64 * 1024;

/// WebSocket 帧包装：写时加掩码，读时解帧（服务端帧不带掩码）。
pub struct WsTunnel {
    inner: BoxStream,
    read_buffer: Vec<u8>,
    payload: Vec<u8>,
    closed: bool,
}

impl WsTunnel {
    fn send_frame(&mut self, opcode: u8, data: &[u8]) -> io::Result<()> {
        let mut frame = Vec::with_capacity(data.len() + 14);
        frame.push(0x80 | opcode);
        let mask_bit = 0x80u8;
        if data.len() < 126 {
            frame.push(mask_bit | data.len() as u8);
        } else if data.len() <= u16::MAX as usize {
            frame.push(mask_bit | 126);
            frame.extend_from_slice(&(data.len() as u16).to_be_bytes());
        } else {
            frame.push(mask_bit | 127);
            frame.extend_from_slice(&(data.len() as u64).to_be_bytes());
        }
        let mut mask = [0u8; 4];
        getrandom::getrandom(&mut mask)
            .map_err(|_| io::Error::other("生成掩码失败"))?;
        frame.extend_from_slice(&mask);
        for (index, byte) in data.iter().enumerate() {
            frame.push(byte ^ mask[index % 4]);
        }
        self.inner.write_all(&frame)
    }

    /// 从读缓冲里解析一个帧；返回 `Ok(Some(()))` = 有载荷追加 / `Ok(None)` = 需要更多字节。
    fn parse_frame(&mut self) -> io::Result<Option<()>> {
        let buffer = &self.read_buffer;
        if buffer.len() < 2 {
            return Ok(None);
        }
        let first = buffer[0];
        let second = buffer[1];
        let opcode = first & 0x0F;
        let masked = second & 0x80 != 0;
        let mut length = (second & 0x7F) as u64;
        let mut offset = 2usize;
        if length == 126 {
            if buffer.len() < 4 {
                return Ok(None);
            }
            length = u16::from_be_bytes([buffer[2], buffer[3]]) as u64;
            offset = 4;
        } else if length == 127 {
            if buffer.len() < 10 {
                return Ok(None);
            }
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(&buffer[2..10]);
            length = u64::from_be_bytes(bytes);
            offset = 10;
        }
        if masked {
            offset += 4;
        }
        // 长度是**对端说的**：先卡上限再算偏移，避免溢出 / 巨额分配（P1）。
        if length > WS_MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("WebSocket 帧长 {length} 超上限（{WS_MAX_FRAME}）"),
            ));
        }
        let length = length as usize;
        let total = offset.checked_add(length).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "WebSocket 帧长度溢出")
        })?;
        if buffer.len() < total {
            return Ok(None);
        }
        let mut data = buffer[offset..total].to_vec();
        if masked {
            let mask = &buffer[offset - 4..offset];
            for (index, byte) in data.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }
        self.read_buffer.drain(..total);
        match opcode {
            0x0..=0x2 => {
                self.payload.extend_from_slice(&data);
                Ok(Some(()))
            }
            0x8 => {
                self.closed = true;
                Ok(Some(()))
            }
            0x9 => {
                // ping → pong（客户端帧必须掩码）。
                self.send_frame(0xA, &data)?;
                Ok(Some(()))
            }
            0xA => Ok(Some(())),
            _ => Ok(Some(())),
        }
    }
}

impl Read for WsTunnel {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        loop {
            if !self.payload.is_empty() {
                let count = out.len().min(self.payload.len());
                out[..count].copy_from_slice(&self.payload[..count]);
                self.payload.drain(..count);
                return Ok(count);
            }
            if self.closed {
                return Ok(0);
            }
            // 先尽量把已缓冲的帧全部消费掉。
            while self.parse_frame()?.is_some() {
                if !self.payload.is_empty() || self.closed {
                    break;
                }
            }
            if !self.payload.is_empty() || self.closed {
                continue;
            }
            let mut chunk = [0u8; 8192];
            let read = self.inner.read(&mut chunk)?;
            if read == 0 {
                self.closed = true;
                return Ok(0);
            }
            self.read_buffer.extend_from_slice(&chunk[..read]);
            // 缓冲上限：对端一直发「声明很长却永远发不完」的帧时不能吃光内存。
            if self.read_buffer.len() > WS_MAX_BUFFER {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("WebSocket 读缓冲超过 {WS_MAX_BUFFER} 字节"),
                ));
            }
        }
    }
}

impl Write for WsTunnel {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        // 单帧上限 64KB：更长的写拆成多帧（对端按序拼接）。
        let mut written = 0;
        while written < data.len() {
            let end = (written + 64 * 1024).min(data.len());
            self.send_frame(0x2, &data[written..end])?;
            written = end;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl Stream for WsTunnel {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.inner.set_read_timeout(timeout)
    }
}

/// WebSocket 客户端帧的长度编码（单测用；与 RFC 6455 的三种宽度一致）。
#[cfg(test)]
pub fn ws_length_encoding(len: usize) -> Vec<u8> {
    if len < 126 {
        vec![len as u8]
    } else if len <= u16::MAX as usize {
        let mut out = vec![126u8];
        out.extend_from_slice(&(len as u16).to_be_bytes());
        out
    } else {
        let mut out = vec![127u8];
        out.extend_from_slice(&(len as u64).to_be_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn concatenated_pem_certificates_are_split_into_blocks() {
        let text = "说明\n-----BEGIN CERTIFICATE-----\nAAA\n-----END CERTIFICATE-----\n中间\n-----BEGIN CERTIFICATE-----\nBBB\n-----END CERTIFICATE-----\n尾巴";
        let blocks = pem_blocks(text);
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0].contains("AAA") && !blocks[0].contains("BBB"));
        assert!(blocks[1].contains("BBB"));
        assert!(blocks[0].trim_end().ends_with("-----END CERTIFICATE-----"));
    }

    #[test]
    fn a_bad_ca_is_reported_in_plain_words_before_connecting() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stream = TcpStream::connect(addr).unwrap();
        let options = TlsOptions {
            enabled: true,
            ca: "这不是证书".to_string(),
            ..TlsOptions::default()
        };
        let error = match wrap_tls(Box::new(stream), &options, "example.com") {
            Ok(_) => panic!("坏 PEM 必须在握手前就被拒绝"),
            Err(error) => error,
        };
        assert_eq!(error, "自定义根证书解析失败（没找到 CERTIFICATE 块）");
    }

    #[test]
    fn websocket_length_encoding_covers_three_widths() {
        assert_eq!(ws_length_encoding(5), vec![5]);
        assert_eq!(ws_length_encoding(126), vec![126, 0, 126]);
        assert_eq!(
            ws_length_encoding(70_000).len(),
            9,
            "64 位长度 = 1 字节标记 + 8 字节"
        );
    }

    #[test]
    fn websocket_handshake_and_echo() {
        // 本地 mock 服务端：回 101，然后把收到的帧原样回显（服务端帧不掩码）。
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let read = stream.read(&mut chunk).unwrap();
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..read]);
                if let Some(pos) = find_header_end(&buffer) {
                    buffer.drain(..pos);
                    break;
                }
            }
            stream
                .write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
                )
                .unwrap();
            // 读一个客户端帧（带掩码）并回显为服务端帧。
            let mut frame = buffer;
            while frame.len() < 2 {
                let read = stream.read(&mut chunk).unwrap();
                if read == 0 {
                    return;
                }
                frame.extend_from_slice(&chunk[..read]);
            }
            let masked = frame[1] & 0x80 != 0;
            let mut length = (frame[1] & 0x7F) as usize;
            let mut offset = 2;
            if length == 126 {
                while frame.len() < 4 {
                    let read = stream.read(&mut chunk).unwrap();
                    frame.extend_from_slice(&chunk[..read]);
                }
                length = u16::from_be_bytes([frame[2], frame[3]]) as usize;
                offset = 4;
            }
            if masked {
                offset += 4;
            }
            while frame.len() < offset + length {
                let read = stream.read(&mut chunk).unwrap();
                frame.extend_from_slice(&chunk[..read]);
            }
            let mut data = frame[offset..offset + length].to_vec();
            if masked {
                let mask = frame[offset - 4..offset].to_vec();
                for (index, byte) in data.iter_mut().enumerate() {
                    *byte ^= mask[index % 4];
                }
            }
            let mut reply = vec![0x82u8];
            if data.len() < 126 {
                reply.push(data.len() as u8);
            } else {
                reply.push(126);
                reply.extend_from_slice(&(data.len() as u16).to_be_bytes());
            }
            reply.extend_from_slice(&data);
            stream.write_all(&reply).unwrap();
        });

        let tcp = TcpStream::connect(addr).unwrap();
        let mut tunnel = connect_ws(
            Box::new(tcp),
            &WsOptions {
                path: "/ws".to_string(),
                host: String::new(),
            },
            "127.0.0.1",
            addr.port(),
        )
        .unwrap();
        tunnel.write_all(b"hello").unwrap();
        let mut out = [0u8; 5];
        tunnel.read_exact(&mut out).unwrap();
        assert_eq!(&out, b"hello");
        handle.join().unwrap();
    }

    /// HTTP 混淆：先发一个普通 HTTP 请求，读掉 200 响应头之后就是裸字节流。
    #[test]
    fn http_obfs_handshake_and_echo() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            while find_header_end(&buffer).is_none() {
                let read = stream.read(&mut chunk).unwrap();
                assert!(read > 0);
                buffer.extend_from_slice(&chunk[..read]);
            }
            let head = String::from_utf8_lossy(&buffer).to_string();
            assert!(
                head.starts_with("GET /obfs HTTP/1.1\r\n"),
                "首行必须是 GET <path> HTTP/1.1：{head}"
            );
            assert!(head.contains("Host: cdn.example.com\r\n"), "{head}");
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\n")
                .unwrap();
            let read = stream.read(&mut chunk).unwrap();
            stream.write_all(&chunk[..read]).unwrap();
        });

        let tcp = TcpStream::connect(addr).unwrap();
        let mut tunnel = connect_http(
            Box::new(tcp),
            &HttpOptions {
                method: String::new(),
                path: "/obfs".to_string(),
                host: "cdn.example.com".to_string(),
            },
            "127.0.0.1",
            addr.port(),
        )
        .unwrap();
        tunnel.write_all(b"hello").unwrap();
        let mut out = [0u8; 5];
        tunnel.read_exact(&mut out).unwrap();
        assert_eq!(&out, b"hello");
        handle.join().unwrap();
    }

    /// 非 200 必须如实报错（v1 `http_obfs_rejects_non_200` 同口径）。
    #[test]
    fn http_obfs_rejects_non_200() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            while find_header_end(&buffer).is_none() {
                let read = stream.read(&mut chunk).unwrap();
                if read == 0 {
                    return;
                }
                buffer.extend_from_slice(&chunk[..read]);
            }
            stream.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n").unwrap();
        });

        let tcp = TcpStream::connect(addr).unwrap();
        let error = connect_http(
            Box::new(tcp),
            &HttpOptions::default(),
            "127.0.0.1",
            addr.port(),
        )
        .map(|_| ())
        .expect_err("403 必须拒绝");
        assert!(error.contains("403"), "{error}");
        handle.join().unwrap();
    }
}
