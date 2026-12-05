//! 系统协议栈式的 IPv4 TCP NAT + UDP 路由器（TUN 的数据面）。
//!
//! TCP 的数据流：
//! ```text
//! 应用 →(src=198.18.0.1:C, dst=X:P)→ TUN 网卡
//!      → 改写成 (src=198.18.0.2:C, dst=198.18.0.1:L) 灌回 TUN
//!      → Windows 协议栈把它交给本地 198.18.0.1:L 的 TcpListener
//!      → accept 线程查 NAT 表得 (X,P)，按域名/进程定路由，server::dial + server::pipe
//!      → 回包 (src=198.18.0.1:L, dst=198.18.0.2:C) 又进 TUN
//!      → 改回 (src=X:P, dst=198.18.0.1:C) 还给应用
//! ```
//! 这样 TCP 的重传 / 拥塞控制 / 窗口全归系统协议栈，我们只做地址改写 ——
//! 比在用户态手写一套 TCP 状态机可靠得多。
//!
//! UDP 没有「本地监听器」这一步：直连会话用一个钉在物理网卡上的 `UdpSocket`
//! （环路防护），代理会话复用 [`super::udp`] 的上游实现，回包直接拼成 IPv4+UDP
//! 包灌回去。DNS（UDP 53）在本地就地应答：`A` 给 Fake-IP、`AAAA` 给空的 NOERROR。
//!
//! 包解析 / 校验和 / NAT 表 / 包构造都是纯 Rust，单测在任何 host 上都能跑；
//! 只有真正碰 Wintun、winsock、线程的部分按 `cfg(windows)` 收口。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::fakeip::{self, FakeIpPool};

/// TUN 网卡自身的地址（应用看到的源地址）。
pub const TUN_LOCAL: [u8; 4] = [198, 18, 0, 1];
/// 网关 / DNS 地址（NAT 改写后的「假客户端」地址）。
pub const GATEWAY: [u8; 4] = [198, 18, 0, 2];
/// NAT 表项的空闲上限。
pub const NAT_IDLE: Duration = Duration::from_secs(600);
/// 单个 UDP 会话的空闲上限。
pub const UDP_SESSION_IDLE: Duration = Duration::from_secs(120);
/// 轮询粒度（Wintun 没有包可收时用它让出 CPU；也是停机响应时间）。
pub const READ_TICK: Duration = Duration::from_millis(2);
/// 上游 DNS：非 `A` / `AAAA` 的查询（MX / TXT / SRV …）原样转发给它。
pub const UPSTREAM_DNS: (std::net::Ipv4Addr, u16) =
    (std::net::Ipv4Addr::new(223, 5, 5, 5), 53);

const PROTOCOL_TCP: u8 = 6;
const PROTOCOL_UDP: u8 = 17;
/// IPv4 头最短长度。
pub const IPV4_MIN_HEADER: usize = 20;
/// TCP 头最短长度。
pub const TCP_MIN_HEADER: usize = 20;
/// UDP 头固定长度。
pub const UDP_HEADER: usize = 8;

// ─────────────────────────── 校验和 ───────────────────────────

/// 反码和（RFC 1071）。`data` 为奇数长度时末尾按 0 补齐。
pub fn ones_complement_sum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    let mut chunks = data.chunks_exact(2);
    for chunk in &mut chunks {
        sum += u32::from(u16::from_be_bytes([chunk[0], chunk[1]]));
    }
    if let Some(&last) = chunks.remainder().first() {
        sum += u32::from(u16::from_be_bytes([last, 0]));
    }
    sum
}

/// 把 32 位反码和折叠成 16 位校验和（取反）。
pub fn fold_checksum(mut sum: u32) -> u16 {
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

/// IPv4 头校验和（调用时头里的 checksum 字段必须是 0）。
pub fn ipv4_header_checksum(header: &[u8]) -> u16 {
    fold_checksum(ones_complement_sum(header))
}

/// TCP / UDP 校验和（含伪首部：src、dst、0、protocol、长度）。
///
/// 反码和的自校验特性：把算好的校验和填回段里，再算一次会得到 0（单测靠这条断言）。
pub fn transport_checksum(src: [u8; 4], dst: [u8; 4], protocol: u8, segment: &[u8]) -> u16 {
    let length = segment.len() as u16;
    let mut sum = 0u32;
    // 伪首部按两字节累加，避免先拼出一个大 Vec。
    sum += u32::from(u16::from_be_bytes([src[0], src[1]]));
    sum += u32::from(u16::from_be_bytes([src[2], src[3]]));
    sum += u32::from(u16::from_be_bytes([dst[0], dst[1]]));
    sum += u32::from(u16::from_be_bytes([dst[2], dst[3]]));
    sum += u32::from(protocol);
    sum += u32::from(length);
    fold_checksum(sum + ones_complement_sum(segment))
}

// ─────────────────────────── IPv4 解析 / 改写 ───────────────────────────

/// 一个已解析的 IPv4 包（只描述偏移，不改动原缓冲）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ipv4View {
    pub src: [u8; 4],
    pub dst: [u8; 4],
    pub protocol: u8,
    pub header_len: usize,
    pub total_len: usize,
    /// 分片包（MF 或片偏移 != 0）：我们不重组，直接丢。
    pub fragmented: bool,
}

impl Ipv4View {
    /// 载荷（传输层段）。
    pub fn payload<'a>(&self, packet: &'a [u8]) -> &'a [u8] {
        let end = self.total_len.min(packet.len());
        packet.get(self.header_len..end).unwrap_or(&[])
    }
}

/// 解析 IPv4 头。任何不一致（版本、长度、截断）都回 `Err`，由调用方丢包。
pub fn parse_ipv4(packet: &[u8]) -> Result<Ipv4View, String> {
    if packet.len() < IPV4_MIN_HEADER {
        return Err(format!("包长 {} 不足 IPv4 最小头 20 字节", packet.len()));
    }
    if packet[0] >> 4 != 4 {
        return Err(format!("不是 IPv4（版本 {}）", packet[0] >> 4));
    }
    let header_len = (packet[0] & 0x0F) as usize * 4;
    if header_len < IPV4_MIN_HEADER || header_len > packet.len() {
        return Err(format!("IPv4 头长度 {header_len} 非法"));
    }
    let total_len = u16::from_be_bytes([packet[2], packet[3]]) as usize;
    if total_len < header_len {
        return Err(format!("IPv4 总长 {total_len} 小于头长 {header_len}"));
    }
    if total_len > packet.len() {
        return Err(format!("IPv4 总长 {total_len} 超过实际包长 {}", packet.len()));
    }
    let flags_fragment = u16::from_be_bytes([packet[6], packet[7]]);
    Ok(Ipv4View {
        src: [packet[12], packet[13], packet[14], packet[15]],
        dst: [packet[16], packet[17], packet[18], packet[19]],
        protocol: packet[9],
        header_len,
        total_len,
        // MF = 0x2000，片偏移 = 低 13 位。
        fragmented: flags_fragment & 0x3FFF != 0,
    })
}

/// TCP / UDP 的端口对（`(src_port, dst_port)`）。
pub fn ports_of(view: &Ipv4View, packet: &[u8]) -> Option<(u16, u16)> {
    let payload = view.payload(packet);
    let need = match view.protocol {
        PROTOCOL_TCP => TCP_MIN_HEADER,
        PROTOCOL_UDP => UDP_HEADER,
        _ => return None,
    };
    if payload.len() < need {
        return None;
    }
    Some((
        u16::from_be_bytes([payload[0], payload[1]]),
        u16::from_be_bytes([payload[2], payload[3]]),
    ))
}

/// 改写地址与端口并**重算两处校验和**（IPv4 头 + TCP/UDP）。原地改，不重新分配。
pub fn rewrite_endpoints(
    packet: &mut [u8],
    src: [u8; 4],
    dst: [u8; 4],
    src_port: u16,
    dst_port: u16,
) -> Result<(), String> {
    let view = parse_ipv4(packet)?;
    if view.fragmented {
        return Err("分片包不参与改写".to_string());
    }
    packet[12..16].copy_from_slice(&src);
    packet[16..20].copy_from_slice(&dst);
    let header_len = view.header_len;
    let payload_start = header_len;
    let protocol = view.protocol;
    let segment_end = view.total_len;
    match protocol {
        PROTOCOL_TCP if segment_end >= payload_start + TCP_MIN_HEADER => {
            packet[payload_start..payload_start + 2].copy_from_slice(&src_port.to_be_bytes());
            packet[payload_start + 2..payload_start + 4].copy_from_slice(&dst_port.to_be_bytes());
            packet[payload_start + 16..payload_start + 18].copy_from_slice(&[0, 0]);
        }
        PROTOCOL_UDP if segment_end >= payload_start + UDP_HEADER => {
            packet[payload_start..payload_start + 2].copy_from_slice(&src_port.to_be_bytes());
            packet[payload_start + 2..payload_start + 4].copy_from_slice(&dst_port.to_be_bytes());
            // UDP 长度字段不随地址改写变化，保持原值。
            packet[payload_start + 6..payload_start + 8].copy_from_slice(&[0, 0]);
        }
        PROTOCOL_TCP | PROTOCOL_UDP => return Err("传输层段被截断".to_string()),
        _ => return Err(format!("协议 {protocol} 不参与改写")),
    }
    // IPv4 头校验和：字段清零后重算。
    packet[10..12].copy_from_slice(&[0, 0]);
    let header_checksum = ipv4_header_checksum(&packet[..header_len]);
    packet[10..12].copy_from_slice(&header_checksum.to_be_bytes());
    // 传输层校验和：覆盖整个段（头 + 载荷）。
    let segment = packet
        .get(payload_start..segment_end)
        .ok_or("传输层段越界")?
        .to_vec();
    let mut checksum = transport_checksum(src, dst, protocol, &segment);
    if checksum == 0 && protocol == PROTOCOL_UDP {
        // UDP 里 0 表示「没有校验和」，用 0xFFFF 表达「算出来就是 0」。
        checksum = 0xFFFF;
    }
    let checksum_offset = if protocol == PROTOCOL_TCP { 16 } else { 6 };
    packet[payload_start + checksum_offset..payload_start + checksum_offset + 2]
        .copy_from_slice(&checksum.to_be_bytes());
    Ok(())
}

/// 造一个完整的 IPv4 + UDP 包（带正确的两处校验和）。
pub fn build_udp_packet(
    src: [u8; 4],
    src_port: u16,
    dst: [u8; 4],
    dst_port: u16,
    payload: &[u8],
) -> Vec<u8> {
    let total_len = IPV4_MIN_HEADER + UDP_HEADER + payload.len();
    let mut packet = vec![0u8; total_len];
    packet[0] = 0x45; // IPv4，头长 20（DSCP / ECN 保持 0）
    packet[2..4].copy_from_slice(&(total_len as u16).to_be_bytes());
    packet[8] = 64; // TTL
    packet[9] = PROTOCOL_UDP;
    packet[12..16].copy_from_slice(&src);
    packet[16..20].copy_from_slice(&dst);
    packet[20..22].copy_from_slice(&src_port.to_be_bytes());
    packet[22..24].copy_from_slice(&dst_port.to_be_bytes());
    packet[24..26].copy_from_slice(&((UDP_HEADER + payload.len()) as u16).to_be_bytes());
    packet[28..].copy_from_slice(payload);
    let header_checksum = ipv4_header_checksum(&packet[..IPV4_MIN_HEADER]);
    packet[10..12].copy_from_slice(&header_checksum.to_be_bytes());
    let mut checksum = transport_checksum(src, dst, PROTOCOL_UDP, &packet[20..]);
    if checksum == 0 {
        checksum = 0xFFFF;
    }
    packet[26..28].copy_from_slice(&checksum.to_be_bytes());
    packet
}

/// 这个包是不是 DNS 查询（UDP 目标端口 53）。DNS 一律本地接管，防泄漏。
#[cfg(test)]
pub fn is_dns_packet(view: &Ipv4View, packet: &[u8]) -> bool {
    if view.protocol != PROTOCOL_UDP {
        return false;
    }
    matches!(ports_of(view, packet), Some((_, 53)))
}

// ─────────────────────────── NAT 表 ───────────────────────────

/// 一条 NAT 映射：客户端的源端口 `C` ↔ 真实目标 `(X, P)`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginalDest {
    pub dst_ip: [u8; 4],
    pub dst_port: u16,
    /// 最后一次活动的时刻（惰性回收用）。
    pub last_active: Instant,
}

/// `client_port -> OriginalDest` 的线程安全表。
///
/// 以客户端源端口为键：整条路径上唯一不会撞的就是它（同一应用连不同 `X:P`
/// 会各自拿到不同的 `C`，系统分配时保证唯一）。
pub struct NatTable {
    inner: Mutex<HashMap<u16, OriginalDest>>,
    capacity: usize,
}

impl Default for NatTable {
    fn default() -> Self {
        Self::with_capacity(4096)
    }
}

impl NatTable {
    pub fn with_capacity(capacity: usize) -> Self {
        NatTable {
            inner: Mutex::new(HashMap::new()),
            capacity: capacity.max(1),
        }
    }

    /// 表里有多少条（诊断 + 单测）。
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.inner.lock().map(|map| map.len()).unwrap_or(0)
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 登记一条映射（同端口覆盖：客户端复用这个端口必然是新的连接）。
    pub fn insert(&self, client_port: u16, dst_ip: [u8; 4], dst_port: u16) {
        let Ok(mut map) = self.inner.lock() else {
            return;
        };
        if map.len() >= self.capacity && !map.contains_key(&client_port) {
            // 满了先回收最旧的一条，避免表无限增长。
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, entry)| entry.last_active)
                .map(|(port, _)| *port)
            {
                map.remove(&oldest);
            }
        }
        map.insert(
            client_port,
            OriginalDest {
                dst_ip,
                dst_port,
                last_active: Instant::now(),
            },
        );
    }

    /// 查一条映射并刷新活跃时间。
    pub fn lookup(&self, client_port: u16) -> Option<OriginalDest> {
        let mut map = self.inner.lock().ok()?;
        let entry = map.get_mut(&client_port)?;
        entry.last_active = Instant::now();
        Some(entry.clone())
    }

    /// 只读查询（不动活跃时间；测试与日志用）。
    #[cfg(test)]
    pub fn peek(&self, client_port: u16) -> Option<OriginalDest> {
        let map = self.inner.lock().ok()?;
        map.get(&client_port).cloned()
    }

    /// 手工删一条（单测用；生产路径由 `evict_idle` 统一回收）。
    #[cfg(test)]
    pub fn remove(&self, client_port: u16) -> Option<OriginalDest> {
        self.inner.lock().ok()?.remove(&client_port)
    }

    /// 回收空闲超过 `idle` 的项，返回回收条数。
    pub fn evict_idle(&self, idle: Duration) -> usize {
        let Ok(mut map) = self.inner.lock() else {
            return 0;
        };
        let before = map.len();
        let now = Instant::now();
        map.retain(|_, entry| now.duration_since(entry.last_active) < idle);
        before - map.len()
    }

    /// 清空（停 TUN 时调用）。
    pub fn clear(&self) {
        if let Ok(mut map) = self.inner.lock() {
            map.clear();
        }
    }
}

// ─────────────────────────── 会话级 Fake-IP ───────────────────────────

/// 全局 Fake-IP 池（TUN 会话级；停 TUN 时清空）。
fn pool() -> &'static Mutex<FakeIpPool> {
    static POOL: OnceLock<Mutex<FakeIpPool>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(FakeIpPool::default()))
}

/// 给域名分配（或复用）Fake-IP。池被毒化或分配越界时回 `None`（调用方按失败处理）。
pub fn fakeip_assign(domain: &str) -> Option<std::net::Ipv4Addr> {
    let address = pool().lock().ok()?.assign(domain)?;
    // 兜底断言：池实现若把网关或广播发出来，这里必须拦住（宁可不回答案）。
    if fakeip::in_pool_range(address) {
        Some(address)
    } else {
        None
    }
}

/// Fake-IP → 域名（不在池里就回 `None`）。
pub fn fakeip_lookup(address: std::net::Ipv4Addr) -> Option<String> {
    pool().lock().ok()?.lookup(address)
}

/// 清空 Fake-IP 池（停 TUN 时调用）。
pub fn fakeip_clear() {
    if let Ok(mut pool) = pool().lock() {
        pool.clear();
    }
}

/// 把「目标 IP」翻译成规则要用的 host：Fake-IP 反查域名，否则用点分文本。
pub fn host_for(dst: [u8; 4]) -> String {
    let address = std::net::Ipv4Addr::from(dst);
    if fakeip::is_fake_ip(address) {
        if let Some(domain) = fakeip_lookup(address) {
            return domain;
        }
    }
    address.to_string()
}

// ─────────────────────────── Windows 运行时 ───────────────────────────

#[cfg(windows)]
pub use runtime::TunHandle;

#[cfg(windows)]
mod runtime {
    use std::net::{Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::native_proxy::{process, server, tun_win, udp as udp_mod, wintun, Route, Shared};

    /// Wintun 给的 LUID 是 `u64`，IpHelper 要 `NET_LUID_LH`。
    fn net_luid(value: u64) -> windows::Win32::NetworkManagement::Ndis::NET_LUID_LH {
        windows::Win32::NetworkManagement::Ndis::NET_LUID_LH { Value: value }
    }

    /// 每个 UDP 会话的上行队列上限（满了丢包，绝不阻塞读线程）。
    const UDP_QUEUE: usize = 64;
    /// 同时最多几个「非 A/AAAA DNS 转发」线程（超了直接丢包，绝不无限开线程）。
    const DNS_FORWARD_SLOTS: usize = 8;
    /// 最近一次「DNS 转发槽位」不足的计数（诊断用，只增不减）。
    static DNS_FORWARD_DROPPED: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);

    /// 会话句柄：`None` = 已经开始停机（`WintunEndSession` 已跑完）。
    ///
    /// 为什么外面套一层 `Option`：UDP 会话线程是**按需**起的，停机时不一定已经退出，
    /// 它们手里都握着这个 `Arc` 的副本。如果只靠引用计数决定 `WintunEndSession` 的时机，
    /// 它会拖到适配器都关了之后才执行 —— 那是一次挂在内核对象上的悬空调用。
    /// 套一层 `Option` 就能在 `stop()` 里**确定性地**把会话结束掉，之后所有持副本的
    /// 线程拿到的都是 `None`（安静跳过），不需要它们先退场。
    type SharedSession = Arc<Mutex<Option<wintun::WintunSession>>>;

    /// 一次 TUN 会话的全部句柄。
    ///
    /// 停机次序是硬要求（[`TunHandle::shutdown`] 逐条执行，与字段声明顺序无关）：
    ///   1. `stop` / `threads` —— 线程先停并 join；
    ///   2. `session` —— `WintunEndSession`；
    ///   3. `guard` —— `TunNetworkGuard::drop()` 删两条 /1 路由、复位 DNS 与出站绑定；
    ///   4. `adapter` —— `WintunCloseAdapter`；
    ///   5. `library` —— `FreeLibrary(wintun.dll)`。
    ///
    /// 任意两步调换都是 `0xC0000005`：库卸了再去调它的导出、适配器关了再结束会话，
    /// 都是对已经失效的指针/内核对象的调用。第 4、5 步用 `Option::take()` 显式执行，
    /// 所以**重排字段也不会改变行为**。
    pub struct TunHandle {
        stop: Arc<AtomicBool>,
        threads: Vec<JoinHandle<()>>,
        session: SharedSession,
        /// 路由守卫：`Drop` 删两条 /1 路由并把出站绑定归零。
        guard: tun_win::TunNetworkGuard,
        /// 适配器：必须活得比会话久、比库短。
        ///
        /// 用 `Option` 只是为了让 [`TunHandle::shutdown`] 能**显式**把它 drop 掉 ——
        /// 依赖「字段声明顺序」太脆弱（有人重排字段就是一次崩）。
        adapter: Option<wintun::WintunAdapter>,
        /// 驱动库：整条链上最后放手的那一个（`FreeLibrary`）。
        library: Option<Arc<wintun::WintunLibrary>>,
        nat: Arc<NatTable>,
        listener_port: u16,
        stopped: bool,
    }

    impl TunHandle {
        /// 建适配器、开会话、装路由，并拉起读 / 监听 / 回收线程。
        pub fn start(root: &std::path::Path, shared: Arc<Shared>) -> Result<Self, String> {
            let library = Arc::new(wintun::WintunLibrary::load(root)?);
            // 先试「复用上次留下的同名适配器」，再试创建（创建需要管理员）。
            //
            // 适配器与库都**留在 `TunHandle` 里**：它们的 `Drop` 分别对应
            // `WintunCloseAdapter` / `FreeLibrary`，提前丢掉任何一个，
            // 第一次 `WintunReceivePacket` 就会崩。
            let adapter = match library.open_adapter(wintun::ADAPTER_NAME) {
                Ok(adapter) => adapter,
                Err(_) => library.create_adapter(wintun::ADAPTER_NAME)?,
            };
            let luid = adapter.luid();
            let session = adapter.start_session(wintun::SESSION_CAPACITY)?;
            // 路由守卫：装地址 + 两条 /1 路由 + 静态 DNS，并记下物理出口（环路防护）。
            let guard = tun_win::TunNetworkGuard::install(net_luid(luid))?;

            // 本地监听器：TUN 里的 TCP 包会被改写成「连这里」。
            let listener = TcpListener::bind((Ipv4Addr::from(TUN_LOCAL), 0))
                .map_err(|e| format!("绑定 TUN 本地监听器失败：{e}"))?;
            let listener_port = listener
                .local_addr()
                .map_err(|e| format!("读取 TUN 监听端口失败：{e}"))?
                .port();
            listener
                .set_nonblocking(true)
                .map_err(|e| format!("TUN 监听器非阻塞失败：{e}"))?;

            fakeip_clear();
            let nat = Arc::new(NatTable::default());
            let stop = Arc::new(AtomicBool::new(false));
            let session: SharedSession = Arc::new(Mutex::new(Some(session)));
            let mut threads = Vec::new();

            {
                let stop = Arc::clone(&stop);
                let nat = Arc::clone(&nat);
                let session = Arc::clone(&session);
                let shared = Arc::clone(&shared);
                threads.push(
                    std::thread::Builder::new()
                        .name("lunac-tun-read".to_string())
                        .spawn(move || read_loop(session, nat, shared, listener_port, stop))
                        .map_err(|e| format!("启动 TUN 读线程失败：{e}"))?,
                );
            }
            {
                let stop = Arc::clone(&stop);
                let nat = Arc::clone(&nat);
                let shared = Arc::clone(&shared);
                threads.push(
                    std::thread::Builder::new()
                        .name("lunac-tun-accept".to_string())
                        .spawn(move || accept_loop(listener, nat, shared, stop))
                        .map_err(|e| format!("启动 TUN 监听线程失败：{e}"))?,
                );
            }
            {
                let stop = Arc::clone(&stop);
                let nat = Arc::clone(&nat);
                threads.push(
                    std::thread::Builder::new()
                        .name("lunac-tun-gc".to_string())
                        .spawn(move || {
                            while !stop.load(Ordering::Acquire) {
                                std::thread::sleep(Duration::from_secs(5));
                                nat.evict_idle(NAT_IDLE);
                            }
                        })
                        .map_err(|e| format!("启动 TUN 回收线程失败：{e}"))?,
                );
            }

            Ok(TunHandle {
                stop,
                threads,
                session,
                guard,
                adapter: Some(adapter),
                library: Some(library),
                nat,
                listener_port,
                stopped: false,
            })
        }

        pub fn listener_port(&self) -> u16 {
            self.listener_port
        }

        pub fn if_index(&self) -> u32 {
            self.guard.if_index()
        }

        pub fn outbound_if_index(&self) -> u32 {
            self.guard.outbound_if_index()
        }

        /// 停会话并等线程退出（线程都是 2 ms 轮询，不会等太久）。
        ///
        /// 顺序是硬要求，见 [`TunHandle`] 的字段注释：先让线程停（否则它们还在往 TUN
        /// 里灌包），再结束会话，再拆路由，最后由字段析构关适配器、卸库。
        pub fn stop(mut self) {
            self.shutdown();
        }

        /// 幂等的停机序列（`stop()` 与 `Drop` 共用）。
        fn shutdown(&mut self) {
            if self.stopped {
                return;
            }
            self.stopped = true;
            // 1) 线程先停：它们还在用会话与 NAT 表。
            self.stop.store(true, Ordering::Release);
            for handle in self.threads.drain(..) {
                let _ = handle.join();
            }
            // 2) 结束会话（`WintunEndSession`）：必须在关适配器之前。
            //    连带把 UDP 会话线程手里的副本变成空操作 —— 它们不参与 join。
            if let Ok(mut slot) = self.session.lock() {
                *slot = None;
            }
            // 3) 拆路由 + 复位出站绑定（`guard` 的 `Drop` 再兜一次，幂等）。
            self.guard.uninstall();
            self.nat.clear();
            super::fakeip_clear();
            // 4) 关适配器（`WintunCloseAdapter`）：必须在 `FreeLibrary` 之前。
            drop(self.adapter.take());
            // 5) 卸库（`FreeLibrary`）：最后一个强引用在这里放手。
            drop(self.library.take());
        }
    }

    impl Drop for TunHandle {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    /// 读线程：TUN → 协议栈。
    fn read_loop(
        session: SharedSession,
        nat: Arc<NatTable>,
        shared: Arc<Shared>,
        listener_port: u16,
        stop: Arc<AtomicBool>,
    ) {
        while !stop.load(Ordering::Acquire) {
            let mut packet = match receive(&session) {
                // 会话已经被 `shutdown()` 结束：线程退场。
                None => break,
                // 这一刻没有包（Wintun 用 `ERROR_NO_MORE_ITEMS` 表达）：让出 CPU 再来。
                Some(None) => {
                    std::thread::sleep(READ_TICK);
                    continue;
                }
                Some(Some(packet)) => packet,
            };
            let Ok(view) = parse_ipv4(&packet) else {
                continue;
            };
            if view.fragmented {
                continue;
            }
            let Some((src_port, dst_port)) = ports_of(&view, &packet) else {
                continue;
            };
            match view.protocol {
                PROTOCOL_TCP => {
                    // 回程：src=198.18.0.1:L, dst=198.18.0.2:C
                    if view.src == TUN_LOCAL && src_port == listener_port && view.dst == GATEWAY {
                        if let Some(entry) = nat.lookup(dst_port) {
                            if rewrite_endpoints(
                                &mut packet,
                                entry.dst_ip,
                                TUN_LOCAL,
                                entry.dst_port,
                                dst_port,
                            )
                            .is_ok()
                            {
                                send(&session, &packet, &stop);
                            }
                        }
                        continue;
                    }
                    // 去程只处理「发往外部」的（目的地是 TUN 自己就放过）。
                    if view.dst == TUN_LOCAL {
                        continue;
                    }
                    nat.insert(src_port, view.dst, dst_port);
                    if rewrite_endpoints(&mut packet, GATEWAY, TUN_LOCAL, src_port, listener_port)
                        .is_ok()
                    {
                        send(&session, &packet, &stop);
                    }
                }
                PROTOCOL_UDP => {
                    if view.src == TUN_LOCAL && view.dst == GATEWAY {
                        // 我们自己造的包又回到 TUN：不该发生，直接忽略防环。
                        continue;
                    }
                    if dst_port == 53 {
                        handle_dns(&session, &view, &packet, Arc::clone(&stop));
                        continue;
                    }
                    let payload = view.payload(&packet);
                    let body = payload.get(UDP_HEADER..).unwrap_or(&[]).to_vec();
                    if body.is_empty() {
                        continue;
                    }
                    let key = (view.dst, dst_port, src_port);
                    if push_to_session(key, &body) {
                        continue;
                    }
                    let _ = &shared;
                    spawn_udp_session(
                        Arc::clone(&session),
                        Arc::clone(&shared),
                        view.dst,
                        dst_port,
                        src_port,
                        body,
                        Arc::clone(&stop),
                    );
                }
                _ => {}
            }
        }
    }

    /// 发一个包回 TUN（环满时短暂让出再试）。
    ///
    /// `stop` 是**必需**参数：没有它，一个已经停机的会话 + 一个持续产生回包的 UDP
    /// 线程就能把这里卡住（环满时最多 8 次 × 1 ms，但停机窗口里没人消费）。
    /// 有它就能在停机信号出现的第一次立刻放弃，线程不会拖住 `stop()` 的 join。
    fn send(session: &SharedSession, packet: &[u8], stop: &AtomicBool) {
        let Ok(session) = session.lock() else {
            return;
        };
        // 停机后 `None`：安静丢掉，绝不 panic。
        let Some(session) = session.as_ref() else {
            return;
        };
        for attempt in 0..8 {
            if session.send(packet) {
                return;
            }
            if stop.load(Ordering::Acquire) {
                return;
            }
            if attempt < 7 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    /// 从 TUN 收一个包。
    ///
    /// 返回 `Some(Some(bytes))` = 收到包；`Some(None)` = 暂时没有包（让出 CPU 再来）；
    /// `None` = 会话已经结束（线程该退出了）。
    fn receive(session: &SharedSession) -> Option<Option<Vec<u8>>> {
        let guard = session.lock().ok()?;
        let inner = guard.as_ref()?;
        Some(inner.receive())
    }

    /// DNS 就地应答：`A` → Fake-IP，`AAAA` → 空的 NOERROR，其它记录类型转发上游。
    fn handle_dns(session: &SharedSession, view: &Ipv4View, packet: &[u8], stop: Arc<AtomicBool>) {
        let payload = view.payload(packet);
        let Some(query_bytes) = payload.get(UDP_HEADER..) else {
            return;
        };
        let Ok(query) = fakeip::decode_query(query_bytes) else {
            return;
        };
        if !query.is_query() {
            return;
        }
        let Some((src_port, _)) = ports_of(view, packet) else {
            return;
        };
        match query.qtype {
            // `A`：给假地址，后面的流量才能反查出域名。
            fakeip::TYPE_A => {
                let answer = fakeip_assign(&query.name);
                let response = fakeip::encode_response(&query, answer, fakeip::FAKE_TTL);
                let reply = build_udp_packet(view.dst, 53, TUN_LOCAL, src_port, &response);
                send(session, &reply, &stop);
            }
            // `AAAA`：本地回空的 NOERROR。放过去就等于让客户端拿到真 IPv6 地址、
            // 然后绕过 TUN 直连（DNS 泄漏 + 分流失效）。
            fakeip::TYPE_AAAA => {
                let response = fakeip::encode_response(&query, None, fakeip::FAKE_TTL);
                let reply = build_udp_packet(view.dst, 53, TUN_LOCAL, src_port, &response);
                send(session, &reply, &stop);
            }
            // 其它类型（MX / TXT / SRV …）原样转发给上游，把应答抄回来。
            //
            // **绝不在这里等**：`handle_dns` 跑在 `read_loop` 里，同步等上游 DNS
            // 会把整条数据面卡住 2 秒（这期间所有 TCP/UDP 包全堵在 TUN 里）。
            // 所以转发交给一个临时线程，读线程立刻回去收下一个包。
            _ => forward_dns_off_thread(
                Arc::clone(session),
                view.dst,
                src_port,
                query_bytes.to_vec(),
                stop,
            ),
        }
    }

    /// 把「非 A / AAAA 的上游 DNS 转发」扔到后台线程，`read_loop` 立即返回。
    ///
    /// 用原子计数器做轻量限流：槽位满了直接丢这个查询（DNS 客户端会自己重试）——
    /// 既不会无限开线程，也不会让读线程等。
    fn forward_dns_off_thread(
        session: SharedSession,
        dst_ip: [u8; 4],
        client_port: u16,
        query: Vec<u8>,
        stop: Arc<AtomicBool>,
    ) {
        /// 当前占用的转发槽位。
        static SLOTS_IN_USE: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);

        // 先抢槽位：`fetch_update` 保证并发下也不会超过上限。
        let acquired = SLOTS_IN_USE
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                (current < DNS_FORWARD_SLOTS).then_some(current + 1)
            })
            .is_ok();
        if !acquired {
            DNS_FORWARD_DROPPED.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("lunac-tun-dnsfwd".to_string())
            .spawn(move || {
                forward_dns_upstream(&session, dst_ip, client_port, &query, &stop);
                // 线程结束（无论成败）都要还槽位，否则转几次就永久卡死。
                SLOTS_IN_USE.fetch_sub(1, Ordering::AcqRel);
            });
        if spawned.is_err() {
            // 线程都起不来（极端情况）：这个查询就当丢了，客户端会重试。
            SLOTS_IN_USE.fetch_sub(1, Ordering::AcqRel);
            DNS_FORWARD_DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 真正的上游转发（在后台线程里跑，允许阻塞 2 秒）。
    fn forward_dns_upstream(
        session: &SharedSession,
        dst_ip: [u8; 4],
        client_port: u16,
        query: &[u8],
        stop: &AtomicBool,
    ) {
        let Ok(socket) = UdpSocket::bind("0.0.0.0:0") else {
            return;
        };
        // 转发 socket 同样要钉物理网卡，否则它自己也会被 TUN 抓走（环路）。
        tun_win::bind_outbound_udp(&socket);
        let upstream = SocketAddr::from(UPSTREAM_DNS);
        if socket.send_to(query, upstream).is_err() {
            return;
        }
        let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
        let mut buffer = vec![0u8; 4096];
        // 只收一个包，且必须来自上游（否则可能是别人串进来的应答）。
        if let Ok((len, from)) = socket.recv_from(&mut buffer) {
            if from == upstream {
                let reply =
                    build_udp_packet(dst_ip, 53, TUN_LOCAL, client_port, &buffer[..len]);
                send(session, &reply, stop);
            }
        }
    }

    /// 会话键：`(目标 IP, 目标端口, 客户端端口)`。
    type SessionKey = ([u8; 4], u16, u16);

    fn sessions() -> &'static Mutex<HashMap<SessionKey, SyncSender<Vec<u8>>>> {
        static SESSIONS: OnceLock<Mutex<HashMap<SessionKey, SyncSender<Vec<u8>>>>> = OnceLock::new();
        SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn register_session(key: SessionKey, tx: SyncSender<Vec<u8>>) -> bool {
        match sessions().lock() {
            Ok(mut map) => {
                map.insert(key, tx);
                true
            }
            Err(_) => false,
        }
    }

    fn unregister_session(key: SessionKey) {
        if let Ok(mut map) = sessions().lock() {
            map.remove(&key);
        }
    }

    /// 把一个数据报塞进已存在的会话；没有会话或队列满就回 `false`（调用方新建线程）。
    fn push_to_session(key: SessionKey, body: &[u8]) -> bool {
        let Ok(map) = sessions().lock() else {
            return false;
        };
        let Some(tx) = map.get(&key) else {
            return false;
        };
        tx.try_send(body.to_vec()).is_ok()
    }

    /// 起一个 UDP 会话线程（首个数据报已经在 `first` 里）。
    fn spawn_udp_session(
        session: SharedSession,
        shared: Arc<Shared>,
        dst_ip: [u8; 4],
        dst_port: u16,
        client_port: u16,
        first: Vec<u8>,
        stop: Arc<AtomicBool>,
    ) {
        let (tx, rx) = sync_channel::<Vec<u8>>(UDP_QUEUE);
        if tx.send(first).is_err() {
            return;
        }
        let key = (dst_ip, dst_port, client_port);
        if !register_session(key, tx) {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("lunac-tun-udp".to_string())
            .spawn(move || {
                udp_session_loop(session, shared, dst_ip, dst_port, client_port, rx, stop);
                unregister_session(key);
            });
        if spawned.is_err() {
            unregister_session(key);
        }
    }

    /// 单个 UDP 会话：直连用物理网卡上的 socket，代理走 udp 模块的上游。
    fn udp_session_loop(
        session: SharedSession,
        shared: Arc<Shared>,
        dst_ip: [u8; 4],
        dst_port: u16,
        client_port: u16,
        rx: Receiver<Vec<u8>>,
        stop: Arc<AtomicBool>,
    ) {
        let host = host_for(dst_ip);
        let target = server::Target {
            host: host.clone(),
            port: dst_port,
        };
        if shared.needs_process() {
            // UDP 没有连接，进程归属不可靠；这里取「本机是否有该端口」的判断不成立，
            // 所以显式传 `None`（规则里 PROCESS-NAME 对 UDP 一律不命中）。
            let _ = &target;
        }
        let (route, detail) = shared.decide_route(&target.host, None);
        crate::native_proxy::record_request(&target.host, target.port, route, detail);
        match route {
            Route::Rejected => {}
            Route::Direct => direct_udp_loop(
                &session,
                &shared,
                dst_ip,
                dst_port,
                client_port,
                rx,
                stop,
                &target.host,
            ),
            Route::Node => node_udp_loop(&session, &shared, dst_ip, dst_port, client_port, rx, stop, &target),
        }
    }

    /// 直连 UDP 会话。
    ///
    /// `dst_ip` 可能是 Fake-IP（`198.18.x.x`）—— 那是我们编出来的地址，直接发出去
    /// 会被 TUN 抓回来永远出不来。所以这种目标先用 `host`（由 Fake-IP 反查得到的
    /// 域名）走 [`tun_win::resolve_ipv4_direct`] 问出真实 IPv4 再发；回包的源地址
    /// 仍然写 `dst_ip`，客户端才认得出来。
    #[allow(clippy::too_many_arguments)]
    fn direct_udp_loop(
        session: &SharedSession,
        shared: &Arc<Shared>,
        dst_ip: [u8; 4],
        dst_port: u16,
        client_port: u16,
        rx: Receiver<Vec<u8>>,
        stop: Arc<AtomicBool>,
        host: &str,
    ) {
        let Ok(socket) = UdpSocket::bind("0.0.0.0:0") else {
            return;
        };
        // 环路防护：出站 socket 必须钉在物理网卡上。
        tun_win::bind_outbound_udp(&socket);
        // 目标地址：正常情况下就是 `dst_ip` 本身。但 `dst_ip` 落在 Fake-IP 段时它是
        // **我们编出来的地址**，绝不能拿去发包（TUN 会把包再抓回来，永远发不出去）。
        // 这时用 `tun_win::resolve_ipv4_direct` 走物理网卡上的真 DNS 问出真实 IPv4。
        let destination = Ipv4Addr::from(dst_ip);
        let real_ip = if fakeip::is_fake_ip(destination) {
            match tun_win::resolve_ipv4_direct(host) {
                Ok(addresses) => match addresses.first().copied() {
                    Some(address) => address,
                    None => return,
                },
                // 解析不出来就别发：宁可丢这一个 UDP 会话，也不要往假地址发包。
                Err(_) => return,
            }
        } else {
            destination
        };
        let remote = SocketAddr::from((real_ip, dst_port));
        if socket.set_nonblocking(true).is_err() {
            return;
        }
        let mut buffer = vec![0u8; 65535];
        let mut last = Instant::now();
        while !stop.load(Ordering::Acquire) {
            // 上行：把排队的报文都发出去。
            while let Ok(body) = rx.try_recv() {
                if socket.send_to(&body, remote).is_ok() {
                    shared.up.fetch_add(body.len() as u64, Ordering::Relaxed);
                    last = Instant::now();
                }
            }
            match socket.recv_from(&mut buffer) {
                Ok((len, from)) => {
                    // 只认我们发的那个对端（UDP 可以被任意源伪造，这里做一次过滤）。
                    if from.ip() != real_ip || from.port() != dst_port {
                        continue;
                    }
                    shared.down.fetch_add(len as u64, Ordering::Relaxed);
                    // 回包的**源地址仍然写回 `dst_ip`**：客户端当初问的就是这个地址，
                    // 换成真实 IP 会让它的 socket 认不出这条应答。
                    let packet =
                        build_udp_packet(dst_ip, dst_port, TUN_LOCAL, client_port, &buffer[..len]);
                    send(session, &packet, &stop);
                    last = Instant::now();
                }
                Err(ref error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if last.elapsed() > UDP_SESSION_IDLE {
                        return;
                    }
                    std::thread::sleep(READ_TICK);
                }
                Err(_) => return,
            }
        }
    }

    // 参数都是这条会话的身份 + 通道，逐个传更直观；拆 struct 只会搬移同样的字段。
    #[allow(clippy::too_many_arguments)]
    fn node_udp_loop(
        session: &SharedSession,
        shared: &Arc<Shared>,
        dst_ip: [u8; 4],
        dst_port: u16,
        client_port: u16,
        rx: Receiver<Vec<u8>>,
        stop: Arc<AtomicBool>,
        target: &server::Target,
    ) {
        let Ok(mut upstream) = udp_mod::open_upstream_for_tun(shared, target) else {
            return;
        };
        let mut last = Instant::now();
        while !stop.load(Ordering::Acquire) {
            match rx.recv_timeout(READ_TICK) {
                Ok(body) => {
                    if upstream.send_public(target, &body).is_ok() {
                        shared.up.fetch_add(body.len() as u64, Ordering::Relaxed);
                    }
                    last = Instant::now();
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            match upstream.recv_public() {
                Ok(Some((_host, _port, payload))) => {
                    shared.down.fetch_add(payload.len() as u64, Ordering::Relaxed);
                    let packet =
                        build_udp_packet(dst_ip, dst_port, TUN_LOCAL, client_port, &payload);
                    send(session, &packet, &stop);
                    last = Instant::now();
                }
                Ok(None) => {
                    if last.elapsed() > UDP_SESSION_IDLE {
                        return;
                    }
                }
                Err(_) => return,
            }
        }
    }

    /// 监听线程：TUN 灌回来的连接在这里变成真正的出口连接。
    fn accept_loop(
        listener: TcpListener,
        nat: Arc<NatTable>,
        shared: Arc<Shared>,
        stop: Arc<AtomicBool>,
    ) {
        while !stop.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut client, peer)) => {
                    let client_port = peer.port();
                    let Some(entry) = nat.lookup(client_port) else {
                        let _ = client.shutdown(std::net::Shutdown::Both);
                        continue;
                    };
                    let host = host_for(entry.dst_ip);
                    let process_name = if shared.needs_process() {
                        process::name_for_local_port(client_port)
                    } else {
                        None
                    };
                    let target = server::Target {
                        host,
                        port: entry.dst_port,
                    };
                    let (route, detail) =
                        shared.decide_route(&target.host, process_name.as_deref());
                    crate::native_proxy::record_request(
                        &target.host,
                        target.port,
                        route,
                        detail,
                    );
                    if route == Route::Rejected {
                        let _ = client.shutdown(std::net::Shutdown::Both);
                        continue;
                    }
                    let shared = Arc::clone(&shared);
                    let _ = std::thread::Builder::new()
                        .name("lunac-tun-conn".to_string())
                        .spawn(move || {
                            let _ = client.set_nodelay(true);
                            let remote =
                                match server::dial(&shared, &target, process_name.as_deref()) {
                                    Ok(remote) => remote,
                                    Err(reason) => {
                                        eprintln!("[lunac-proxy] TUN 出口连接失败：{reason}");
                                        let _ = client.shutdown(std::net::Shutdown::Both);
                                        return;
                                    }
                                };
                            if let Err(reason) =
                                server::pipe(&mut client, remote, Vec::new(), shared)
                            {
                                eprintln!("[lunac-proxy] TUN 透传结束：{reason}");
                            }
                        });
                }
                Err(ref error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(READ_TICK);
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet_builder(src: [u8; 4], dst: [u8; 4], protocol: u8, payload: &[u8]) -> Vec<u8> {
        let total = IPV4_MIN_HEADER + payload.len();
        let mut packet = vec![0u8; total];
        packet[0] = 0x45;
        packet[2..4].copy_from_slice(&(total as u16).to_be_bytes());
        packet[8] = 64;
        packet[9] = protocol;
        packet[12..16].copy_from_slice(&src);
        packet[16..20].copy_from_slice(&dst);
        packet[IPV4_MIN_HEADER..].copy_from_slice(payload);
        let checksum = ipv4_header_checksum(&packet[..IPV4_MIN_HEADER]);
        packet[10..12].copy_from_slice(&checksum.to_be_bytes());
        packet
    }

    fn tcp_segment(src_port: u16, dst_port: u16, body: &[u8]) -> Vec<u8> {
        let mut segment = vec![0u8; TCP_MIN_HEADER];
        segment[0..2].copy_from_slice(&src_port.to_be_bytes());
        segment[2..4].copy_from_slice(&dst_port.to_be_bytes());
        segment[12] = 0x50; // 数据偏移 20 字节
        segment[13] = 0x02; // SYN
        segment.extend_from_slice(body);
        segment
    }

    fn udp_segment(src_port: u16, dst_port: u16, body: &[u8]) -> Vec<u8> {
        let mut segment = vec![0u8; UDP_HEADER];
        segment[0..2].copy_from_slice(&src_port.to_be_bytes());
        segment[2..4].copy_from_slice(&dst_port.to_be_bytes());
        segment[4..6].copy_from_slice(&((UDP_HEADER + body.len()) as u16).to_be_bytes());
        segment.extend_from_slice(body);
        segment
    }

    #[test]
    fn the_internet_checksum_matches_the_rfc1071_example() {
        // RFC 1071 §3 的算例数据报：00 01 f2 03 f4 f5 f6 f7。
        // 直接相加：1 + 0xf203 + 0xf4f5 + 0xf6f7 = 0x2ddf0。
        // 端回进位（0xddf0 + 0x2）= 0xddf2，取反才是校验和 = 0x220d。
        let data = [0x00u8, 0x01, 0xf2, 0x03, 0xf4, 0xf5, 0xf6, 0xf7];
        assert_eq!(ones_complement_sum(&data), 0x2ddf0);
        assert_eq!(fold_checksum(ones_complement_sum(&data)), 0x220d);
        // 端回进位后的「和」本身是 0xddf2 —— 用取反再取反验证一遍。
        assert_eq!(!fold_checksum(ones_complement_sum(&data)), 0xddf2);
    }

    #[test]
    fn an_odd_length_buffer_is_zero_padded() {
        assert_eq!(
            fold_checksum(ones_complement_sum(&[0x01])),
            fold_checksum(ones_complement_sum(&[0x01, 0x00]))
        );
    }

    #[test]
    fn a_header_checksum_verifies_to_zero_when_recomputed_with_itself() {
        let packet = packet_builder(TUN_LOCAL, [1, 1, 1, 1], PROTOCOL_TCP, &[0u8; 20]);
        assert_eq!(
            fold_checksum(ones_complement_sum(&packet[..IPV4_MIN_HEADER])),
            0,
            "含校验和再算一遍必须得 0（反码和的自校验特性）"
        );
    }

    #[test]
    fn ipv4_parsing_rejects_malformed_headers() {
        assert!(parse_ipv4(&[]).is_err());
        assert!(parse_ipv4(&[0x65; 20]).is_err(), "版本 6 必须拒");
        let mut bad_len = packet_builder(TUN_LOCAL, [1, 1, 1, 1], PROTOCOL_TCP, &[]);
        bad_len[2] = 0xFF;
        assert!(parse_ipv4(&bad_len).is_err());
        let mut bad_header_len = packet_builder(TUN_LOCAL, [1, 1, 1, 1], PROTOCOL_TCP, &[]);
        bad_header_len[0] = 0x44; // 头长 16 < 20
        assert!(parse_ipv4(&bad_header_len).is_err());
    }

    #[test]
    fn a_fragmented_packet_is_flagged() {
        let mut packet = packet_builder(TUN_LOCAL, [1, 1, 1, 1], PROTOCOL_TCP, &[0u8; 20]);
        assert!(!parse_ipv4(&packet).expect("合法包").fragmented);
        packet[6] = 0x20; // MF
        assert!(parse_ipv4(&packet).expect("合法包").fragmented);
        packet[6] = 0;
        packet[7] = 0x10; // 片偏移非 0
        assert!(parse_ipv4(&packet).expect("合法包").fragmented);
    }

    #[test]
    fn ports_are_read_from_both_tcp_and_udp() {
        let tcp = packet_builder(
            TUN_LOCAL,
            [1, 1, 1, 1],
            PROTOCOL_TCP,
            &tcp_segment(51234, 443, &[]),
        );
        let view = parse_ipv4(&tcp).expect("合法包");
        assert_eq!(ports_of(&view, &tcp), Some((51234, 443)));

        let udp = packet_builder(
            TUN_LOCAL,
            GATEWAY,
            PROTOCOL_UDP,
            &udp_segment(5353, 53, b"x"),
        );
        let view = parse_ipv4(&udp).expect("合法包");
        assert_eq!(ports_of(&view, &udp), Some((5353, 53)));

        let icmp = packet_builder(TUN_LOCAL, [1, 1, 1, 1], 1, &[8, 0, 0, 0]);
        let view = parse_ipv4(&icmp).expect("合法包");
        assert_eq!(ports_of(&view, &icmp), None, "ICMP 没有端口概念");
    }

    #[test]
    fn rewriting_a_tcp_packet_keeps_both_checksums_valid() {
        let mut packet = packet_builder(
            TUN_LOCAL,
            [93, 184, 216, 34],
            PROTOCOL_TCP,
            &tcp_segment(51234, 443, b"hello"),
        );
        rewrite_endpoints(&mut packet, GATEWAY, TUN_LOCAL, 51234, 40000).expect("改写必须成功");
        let view = parse_ipv4(&packet).expect("合法包");
        assert_eq!(view.src, GATEWAY);
        assert_eq!(view.dst, TUN_LOCAL);
        assert_eq!(ports_of(&view, &packet), Some((51234, 40000)));
        assert_eq!(
            fold_checksum(ones_complement_sum(&packet[..IPV4_MIN_HEADER])),
            0
        );
        // TCP 校验和自校验：伪首部 + 段，结果必须是 0。
        assert_eq!(
            transport_checksum(
                view.src,
                view.dst,
                PROTOCOL_TCP,
                &packet[IPV4_MIN_HEADER..view.total_len]
            ),
            0
        );
    }

    #[test]
    fn rewriting_a_udp_packet_keeps_both_checksums_valid() {
        let mut packet = packet_builder(
            TUN_LOCAL,
            [198, 18, 0, 16],
            PROTOCOL_UDP,
            &udp_segment(50000, 53, b"query"),
        );
        rewrite_endpoints(&mut packet, GATEWAY, TUN_LOCAL, 50000, 40001).expect("改写必须成功");
        let view = parse_ipv4(&packet).expect("合法包");
        assert_eq!(ports_of(&view, &packet), Some((50000, 40001)));
        assert_eq!(
            fold_checksum(ones_complement_sum(&packet[..IPV4_MIN_HEADER])),
            0
        );
        // UDP 长度字段不因地址改写而变化。
        assert_eq!(
            u16::from_be_bytes([packet[IPV4_MIN_HEADER + 4], packet[IPV4_MIN_HEADER + 5]]),
            (UDP_HEADER + 5) as u16
        );
    }

    #[test]
    fn a_fragmented_packet_is_refused_by_the_rewriter() {
        let mut packet = packet_builder(TUN_LOCAL, [1, 2, 3, 4], PROTOCOL_TCP, &tcp_segment(1234, 80, b""));
        packet[6] = 0x20; // MF
        assert!(rewrite_endpoints(&mut packet, GATEWAY, TUN_LOCAL, 1234, 40000).is_err());
    }

    #[test]
    fn a_truncated_transport_segment_is_refused() {
        let mut packet = packet_builder(TUN_LOCAL, [1, 2, 3, 4], PROTOCOL_TCP, &[0u8; 4]);
        assert!(rewrite_endpoints(&mut packet, GATEWAY, TUN_LOCAL, 1, 2).is_err());
    }

    #[test]
    fn a_built_udp_packet_parses_back_and_validates() {
        let packet = build_udp_packet([198, 18, 0, 16], 443, TUN_LOCAL, 50000, b"response body");
        let view = parse_ipv4(&packet).expect("自造包必须合法");
        assert_eq!(view.src, [198, 18, 0, 16]);
        assert_eq!(view.dst, TUN_LOCAL);
        assert_eq!(view.protocol, PROTOCOL_UDP);
        assert_eq!(view.total_len, packet.len());
        assert_eq!(ports_of(&view, &packet), Some((443, 50000)));
        assert_eq!(
            fold_checksum(ones_complement_sum(&packet[..IPV4_MIN_HEADER])),
            0
        );
        assert_eq!(
            transport_checksum(view.src, view.dst, PROTOCOL_UDP, &packet[IPV4_MIN_HEADER..]),
            0
        );
        assert_eq!(&view.payload(&packet)[UDP_HEADER..], b"response body");
    }

    #[test]
    fn dns_packets_are_recognised_by_destination_port_53() {
        let dns = packet_builder(TUN_LOCAL, GATEWAY, PROTOCOL_UDP, &udp_segment(5353, 53, b"q"));
        let view = parse_ipv4(&dns).expect("合法包");
        assert!(is_dns_packet(&view, &dns));

        let not_dns = packet_builder(TUN_LOCAL, GATEWAY, PROTOCOL_UDP, &udp_segment(5353, 80, b"q"));
        let view = parse_ipv4(&not_dns).expect("合法包");
        assert!(!is_dns_packet(&view, &not_dns));

        // TCP 53（DoT）不算：不能就地伪造 UDP 应答。
        let dot = packet_builder(TUN_LOCAL, GATEWAY, PROTOCOL_TCP, &tcp_segment(1111, 53, b""));
        let view = parse_ipv4(&dot).expect("合法包");
        assert!(!is_dns_packet(&view, &dot));
    }

    #[test]
    fn the_nat_table_maps_client_ports_to_original_destinations() {
        let nat = NatTable::with_capacity(8);
        nat.insert(40000, [93, 184, 216, 34], 443);
        let entry = nat.lookup(40000).expect("必须查得到");
        assert_eq!(entry.dst_ip, [93, 184, 216, 34]);
        assert_eq!(entry.dst_port, 443);
        assert_eq!(nat.len(), 1);
        assert!(nat.peek(40001).is_none());
        assert_eq!(nat.remove(40000).map(|e| e.dst_port), Some(443));
        assert!(nat.is_empty());
    }

    #[test]
    fn the_nat_table_evicts_idle_entries() {
        let nat = NatTable::with_capacity(8);
        nat.insert(1, [1, 1, 1, 1], 80);
        nat.insert(2, [2, 2, 2, 2], 80);
        assert_eq!(nat.evict_idle(Duration::from_nanos(1)), 2);
        assert!(nat.is_empty());
        nat.insert(3, [3, 3, 3, 3], 80);
        assert_eq!(nat.evict_idle(Duration::from_secs(3600)), 0);
        assert_eq!(nat.len(), 1);
    }

    #[test]
    fn the_nat_table_replaces_the_same_client_port() {
        let nat = NatTable::with_capacity(8);
        nat.insert(7, [1, 1, 1, 1], 80);
        nat.insert(7, [2, 2, 2, 2], 81);
        assert_eq!(nat.len(), 1, "同一端口不能留两条");
        let entry = nat.lookup(7).expect("必须查得到");
        assert_eq!(entry.dst_ip, [2, 2, 2, 2]);
        assert_eq!(entry.dst_port, 81);
    }

    #[test]
    fn a_full_nat_table_makes_room_instead_of_growing() {
        let nat = NatTable::with_capacity(2);
        nat.insert(1, [1, 1, 1, 1], 80);
        nat.insert(2, [2, 2, 2, 2], 80);
        nat.insert(3, [3, 3, 3, 3], 80);
        assert_eq!(nat.len(), 2, "容量上限必须守住");
        assert!(nat.peek(3).is_some(), "新条目必须在表里");
    }

    #[test]
    fn clearing_the_nat_table_removes_everything() {
        let nat = NatTable::default();
        nat.insert(1, [1, 1, 1, 1], 80);
        nat.clear();
        assert!(nat.is_empty());
    }

    #[test]
    fn hosts_are_resolved_through_the_fake_ip_pool() {
        fakeip_clear();
        let address = fakeip_assign("example.com").expect("分配必须成功");
        assert_eq!(host_for(address.octets()), "example.com");
        assert_eq!(host_for([1, 1, 1, 1]), "1.1.1.1", "池外地址原样返回点分文本");
        fakeip_clear();
        assert_eq!(
            host_for(address.octets()),
            address.to_string(),
            "池清空后反查不到域名，退回点分文本"
        );
    }

    #[test]
    fn the_gateway_and_local_constants_match_the_adapter_configuration() {
        // 与网卡配置必须逐字节一致，否则 NAT 改写会指向不存在的地址。
        assert_eq!(TUN_LOCAL, crate::native_proxy::wintun::ADAPTER_ADDRESS);
        assert_eq!(GATEWAY, crate::native_proxy::tun_win::FAKEIP_GATEWAY);
        assert_eq!(UPSTREAM_DNS.1, 53);
    }
}
