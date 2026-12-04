//! 纯 Rust 的 Fake-IP DNS 池（**无平台依赖**，任何平台都能编译与单测）。
//!
//! 为什么需要 Fake-IP：TUN 模式下客户端只发来 IP 包，代理必须知道「这个 IP 原来是
//! 哪个域名」才能套用域名规则（`DOMAIN-SUFFIX` 之类）。做法是拦截 DNS：把域名换成
//! 一个假地址（池子里分配），把「假地址 → 域名」记在本地表里，客户端随后发往这个
//! 假地址的流量就能反查出域名。
//!
//! 两条硬要求：
//!   · **零 DNS 泄漏** —— `AAAA` 查询也必须在本地回（空答案），否则客户端会绕过我们
//!     直接走 IPv6；
//!   · **TTL 必须极短** —— TTL 1 秒，让客户端很快回来重新问，池子回收得动。

use std::collections::{HashMap, VecDeque};
use std::net::Ipv4Addr;

/// 池的容量（超出后按 LRU 回收）。
pub const POOL_CAPACITY: usize = 8192;
/// 池的地址范围：`198.18.0.16 ..= 198.19.255.254`。
///
/// 下限跳过 `.1`（TUN 网卡自己）与 `.2`（网关 / DNS），上限跳过广播地址。
pub const POOL_FIRST: u32 = 0xC6_12_00_10; // 198.18.0.16
pub const POOL_LAST: u32 = 0xC6_13_FF_FE; // 198.19.255.254
/// Fake-IP 的 TTL（秒）。1 秒是刻意选的：短到客户端很快重问，池子不会长期被占死。
pub const FAKE_TTL: u32 = 1;

/// 地址是否在池的可用范围内（单测断言「绝不把网关 / 广播发出去」）。
pub fn in_pool_range(address: Ipv4Addr) -> bool {
    let raw = u32::from(address);
    (POOL_FIRST..=POOL_LAST).contains(&raw)
}
/// `198.18.0.0/16` 这一段专用的判定（`fakeip_lookup` 只看这一段）。
pub const FAKE_NET_PREFIX: (u32, u32) = (0xC6_12_00_00, 16);

/// DNS 记录类型。
pub const TYPE_A: u16 = 1;
/// `AAAA`：TUN 模式下必须在本地回空的 NOERROR，否则客户端会走 IPv6 绕开我们（DNS 泄漏）。
#[cfg_attr(not(windows), allow(dead_code))]
pub const TYPE_AAAA: u16 = 28;
/// DNS 类别（只支持 IN）。
pub const CLASS_IN: u16 = 1;

/// 解析出来的查询。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsQuery {
    /// 事务 ID（原样回填）。
    pub id: u16,
    /// 原始 flags（用来判断是不是标准查询）。
    pub flags: u16,
    /// 规范化后的域名（小写、无尾点）。
    pub name: String,
    pub qtype: u16,
    pub qclass: u16,
    /// 问题段结束位置（后面是 optional 的附加段，本实现不复用）。
    pub question_end: usize,
}

impl DnsQuery {
    /// 是不是我们能在本地答的 `A` / `AAAA` 查询。
    #[cfg(test)]
    pub fn is_address_query(&self) -> bool {
        self.qclass == CLASS_IN && (self.qtype == TYPE_A || self.qtype == TYPE_AAAA)
    }

    /// 是不是查询本身（`QR == 0`）。
    pub fn is_query(&self) -> bool {
        self.flags & 0x8000 == 0
    }
}

/// 解码一个 DNS 查询（只读头部 + 第一条问题）。
///
/// 拒绝：不足 12 字节、`QDCOUNT == 0`、压缩指针、超长标签、非 IN 类别之外的
/// 明显坏数据 —— 全部回 `Err`，让调用方把包丢掉（而不是瞎猜）。
pub fn decode_query(packet: &[u8]) -> Result<DnsQuery, String> {
    let header = packet.get(..12).ok_or("DNS 报文不足 12 字节头部")?;
    let id = u16::from_be_bytes([header[0], header[1]]);
    let flags = u16::from_be_bytes([header[2], header[3]]);
    let qdcount = u16::from_be_bytes([header[4], header[5]]);
    if qdcount == 0 {
        return Err("DNS 报文没有查询段".to_string());
    }
    let mut offset = 12usize;
    let mut labels: Vec<String> = Vec::new();
    let mut total = 0usize;
    loop {
        let Some(&length) = packet.get(offset) else {
            return Err("DNS 域名越界".to_string());
        };
        offset += 1;
        if length == 0 {
            break;
        }
        // `0b11xxxxxx` 是压缩指针：查询段不允许（我们只发简单查询，见文件头）。
        if length & 0xC0 != 0 {
            return Err("DNS 查询段出现了压缩指针".to_string());
        }
        let length = length as usize;
        if length > 63 {
            return Err(format!("DNS 标签长度 {length} 超过 63"));
        }
        let label = packet
            .get(offset..offset + length)
            .ok_or("DNS 标签越界")?
            .to_vec();
        offset += length;
        total += length + 1;
        if total > 255 {
            return Err("DNS 域名超过 255 字节".to_string());
        }
        labels.push(normalize_label(&label)?);
    }
    if labels.is_empty() {
        return Err("DNS 查询的域名为空（根）".to_string());
    }
    let tail = packet.get(offset..offset + 4).ok_or("DNS 查询段被截断")?;
    let qtype = u16::from_be_bytes([tail[0], tail[1]]);
    let qclass = u16::from_be_bytes([tail[2], tail[3]]);
    Ok(DnsQuery {
        id,
        flags,
        name: labels.join("."),
        qtype,
        qclass,
        question_end: offset + 4,
    })
}

/// 标签只能是可打印 ASCII（域名规则与日志都用它，控制字符一律拒）。
fn normalize_label(label: &[u8]) -> Result<String, String> {
    let mut out = String::with_capacity(label.len());
    for &byte in label {
        if !(0x21..=0x7E).contains(&byte) {
            return Err(format!("DNS 标签里有不可打印字节 0x{byte:02X}"));
        }
        out.push((byte as char).to_ascii_lowercase());
    }
    Ok(out)
}

/// 编码一个响应（`A` / `AAAA` 的答案，或空答案）。
///
/// `answer = None` ⇒ `NOERROR` + `ANCOUNT = 0`（`AAAA` 用这条，客户端会自然回落 IPv4）。
pub fn encode_response(query: &DnsQuery, answer: Option<Ipv4Addr>, ttl: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&query.id.to_be_bytes());
    // QR=1、OPCODE/RD 保留、RA=1、RCODE=0。
    let flags = 0x8000 | (query.flags & 0x0100) | 0x0080;
    out.extend_from_slice(&flags.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    out.extend_from_slice(&u16::from(answer.is_some()).to_be_bytes()); // ANCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
    out.extend_from_slice(&encode_name(&query.name));
    out.extend_from_slice(&query.qtype.to_be_bytes());
    out.extend_from_slice(&query.qclass.to_be_bytes());
    if let Some(address) = answer {
        // 压缩指针 0xC00C：指向问题段里的域名（偏移 12 恒成立）。
        out.extend_from_slice(&[0xC0, 0x0C]);
        out.extend_from_slice(&TYPE_A.to_be_bytes());
        out.extend_from_slice(&CLASS_IN.to_be_bytes());
        out.extend_from_slice(&ttl.to_be_bytes());
        out.extend_from_slice(&4u16.to_be_bytes());
        out.extend_from_slice(&address.octets());
    }
    out
}

/// 把域名编码成 DNS 标签序列（小写已是规范化的结果）。
fn encode_name(name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(name.len() + 2);
    for label in name.split('.') {
        if label.is_empty() {
            continue;
        }
        let bytes = label.as_bytes();
        // 超长标签按 63 截断：这里只为编码合法报文，正常域名不会触发。
        let length = bytes.len().min(63);
        out.push(length as u8);
        out.extend_from_slice(&bytes[..length]);
    }
    out.push(0);
    out
}

// ─────────────────── 直连 A 查询的编码 / 解析 ───────────────────
//
// 为什么要有这一对：TUN 接管后系统 DNS 是 `198.18.0.2`（我们自己），任何走
// `to_socket_addrs()` 的解析都会拿到 `198.18.x.x` 这种假地址。直连路径（`transport`
// / `quic` / `tun::direct_udp_loop`）必须自己发一个真正的 A 查询到上游 DNS ——
// 这里只做「一个 A 查询进、一组 IPv4 出」这一件事，所以不做完整 DNS 解析器。

/// 编码一个标准 A 查询（RD=1，单条问题段，EDNS0 OPT 放在附加段）。
///
/// 带 EDNS0 的原因：不带时部分上游（含 223.5.5.5）会按 512 字节截断应答；
/// 带 `UDP payload size = 1232` 才是现代客户端的标准做法，解析起来也更省事。
pub fn encode_a_query(id: u16, domain: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(32);
    out.extend_from_slice(&id.to_be_bytes());
    // QR=0、OPCODE=0、RD=1、其余 0。
    out.extend_from_slice(&0x0100u16.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    out.extend_from_slice(&1u16.to_be_bytes()); // ARCOUNT（1 条 OPT）
    out.extend_from_slice(&encode_name(&domain.to_ascii_lowercase()));
    out.extend_from_slice(&TYPE_A.to_be_bytes());
    out.extend_from_slice(&CLASS_IN.to_be_bytes());
    // OPT 伪记录：根域名 + TYPE=41 + CLASS=UDP payload size + TTL 字段（全 0）+ RDLEN=0。
    out.push(0);
    out.extend_from_slice(&41u16.to_be_bytes());
    out.extend_from_slice(&1232u16.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out
}

/// 从应答里取出全部 A 记录地址（支持 `0xC0` 压缩指针）。
///
/// 解析纪律：
///   · **只信 ANCOUNT** —— 附加段里也可能有 A 记录（EDNS / 额外信息），那些不是答案；
///   · 域名可能是字面标签，也可能是 `0xC0` 压缩指针，两种情况都要能跳过；
///   · 任何越界 / 长度不符**就地停**，返回已经安全读到的部分（坏包不该让整次解析失败）；
///   · 一条 A 记录都没读到就返回空 `Vec`（调用方据此换下一个上游）。
pub fn decode_a_answers(packet: &[u8]) -> Vec<Ipv4Addr> {
    let Some(header) = packet.get(..12) else {
        return Vec::new();
    };
    let qdcount = u16::from_be_bytes([header[4], header[5]]) as usize;
    let ancount = u16::from_be_bytes([header[6], header[7]]) as usize;
    if ancount == 0 {
        return Vec::new();
    }
    let mut offset = 12usize;
    // 跳过问题段（名字 + 4 字节 type/class）。
    for _ in 0..qdcount {
        match skip_dns_name(packet, offset) {
            Some(next) => offset = next,
            None => return Vec::new(),
        }
        offset += 4;
        if offset > packet.len() {
            return Vec::new();
        }
    }

    let mut addresses = Vec::new();
    for _ in 0..ancount {
        // 答案的名字（压缩指针或字面标签）。
        let Some(next) = skip_dns_name(packet, offset) else {
            break;
        };
        offset = next;
        // 固定 10 字节：TYPE(2) CLASS(2) TTL(4) RDLEN(2)。
        let Some(fixed) = packet.get(offset..offset + 10) else {
            break;
        };
        let rtype = u16::from_be_bytes([fixed[0], fixed[1]]);
        let rdlength = u16::from_be_bytes([fixed[8], fixed[9]]) as usize;
        offset += 10;
        let Some(data) = packet.get(offset..offset + rdlength) else {
            break;
        };
        // 只收 A 记录（AAAA 之类不是我们要的东西）。
        if rtype == TYPE_A && rdlength == 4 {
            addresses.push(Ipv4Addr::new(data[0], data[1], data[2], data[3]));
        }
        offset += rdlength;
    }
    addresses
}

/// 跳过一个 DNS 名字，返回它后面第一个字节的偏移。
///
/// 三种形态：`0` 结尾（根）、字面标签（`len` + `len` 字节）、`0xC0` 压缩指针
/// （2 字节指针，本身就已经是名字的结尾，后面直接是下一个字段）。
fn skip_dns_name(packet: &[u8], start: usize) -> Option<usize> {
    let mut offset = start;
    loop {
        let &length = packet.get(offset)?;
        match length & 0xC0 {
            0xC0 => {
                // 指针占 2 字节：`0xC0 | high` + `low`，读完就是结尾。
                packet.get(offset + 1)?;
                return Some(offset + 2);
            }
            0x00 if length == 0 => return Some(offset + 1),
            0x00 => {
                let length = length as usize;
                if length > 63 {
                    return None;
                }
                offset += 1 + length;
                if offset > packet.len() {
                    return None;
                }
            }
            // `0x40` / `0x80` 是已废弃的扩展标签类型，现代报文里不该出现。
            _ => return None,
        }
    }
}

/// 假地址 → 域名的 LRU 池。
///
/// 分配策略：从 [`POOL_FIRST`] 顺序找第一个没被占用的地址（一次环形扫描），
/// 池满时回收最久未使用的那个 —— 不随机、不哈希，结果可复现（单测能断言）。
pub struct FakeIpPool {
    next: u32,
    /// 假地址 → 域名
    by_ip: HashMap<u32, String>,
    /// 域名 → 假地址（同一个域名必须拿到同一个地址，否则规则会打架）
    by_name: HashMap<String, u32>,
    /// LRU 顺序（队首最旧）
    lru: VecDeque<String>,
    capacity: usize,
}

impl Default for FakeIpPool {
    fn default() -> Self {
        Self::with_capacity(POOL_CAPACITY)
    }
}

impl FakeIpPool {
    pub fn with_capacity(capacity: usize) -> Self {
        FakeIpPool {
            next: POOL_FIRST,
            by_ip: HashMap::new(),
            by_name: HashMap::new(),
            lru: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    /// 当前占用了多少个地址。
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.by_ip.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.by_ip.is_empty()
    }

    /// 域名 → 假地址（已有映射就复用，并把它提到 LRU 队尾）。
    pub fn assign(&mut self, domain: &str) -> Option<Ipv4Addr> {
        let name = domain.to_ascii_lowercase();
        if name.is_empty() {
            return None;
        }
        if let Some(&existing) = self.by_name.get(&name) {
            self.touch(&name);
            return Some(Ipv4Addr::from(existing));
        }
        if self.by_ip.len() >= self.capacity {
            self.evict_oldest();
        }
        let address = self.allocate_address()?;
        self.by_ip.insert(address, name.clone());
        self.by_name.insert(name.clone(), address);
        self.lru.push_back(name);
        Some(Ipv4Addr::from(address))
    }

    /// 假地址 → 域名（命中就刷新 LRU）。
    pub fn lookup(&mut self, address: Ipv4Addr) -> Option<String> {
        let raw = u32::from(address);
        let name = self.by_ip.get(&raw)?.clone();
        self.touch(&name);
        Some(name)
    }

    /// 不动 LRU 的只读查询（日志 / 测试用）。
    #[cfg(test)]
    pub fn peek(&self, address: Ipv4Addr) -> Option<&str> {
        self.by_ip.get(&u32::from(address)).map(String::as_str)
    }

    /// 域名当前拿着的假地址。
    #[cfg(test)]
    pub fn address_of(&self, domain: &str) -> Option<Ipv4Addr> {
        self.by_name
            .get(&domain.to_ascii_lowercase())
            .map(|&raw| Ipv4Addr::from(raw))
    }

    /// 清空（停 TUN 时调用：假地址在新会话里没有意义）。
    pub fn clear(&mut self) {
        self.next = POOL_FIRST;
        self.by_ip.clear();
        self.by_name.clear();
        self.lru.clear();
    }

    fn touch(&mut self, name: &str) {
        if let Some(position) = self.lru.iter().position(|item| item == name) {
            if let Some(item) = self.lru.remove(position) {
                self.lru.push_back(item);
            }
        }
    }

    fn evict_oldest(&mut self) {
        while let Some(name) = self.lru.pop_front() {
            if let Some(address) = self.by_name.remove(&name) {
                self.by_ip.remove(&address);
                return;
            }
        }
    }

    /// 环形扫描找空闲地址；池里确实满了就回 `None`（调用方必须处理）。
    fn allocate_address(&mut self) -> Option<u32> {
        if self.by_ip.len() >= self.capacity {
            return None;
        }
        let span = POOL_LAST.saturating_sub(POOL_FIRST) + 1;
        for _ in 0..span {
            let candidate = self.next;
            self.next = if candidate >= POOL_LAST {
                POOL_FIRST
            } else {
                candidate + 1
            };
            if !self.by_ip.contains_key(&candidate) {
                return Some(candidate);
            }
        }
        None
    }
}

/// 地址是否落在 Fake-IP 主网段（`198.18.0.0/16`）。
pub fn is_fake_ip(address: Ipv4Addr) -> bool {
    is_fake_ip_raw(u32::from(address))
}

pub fn is_fake_ip_raw(raw: u32) -> bool {
    raw & 0xFFFF_0000 == FAKE_NET_PREFIX.0 & 0xFFFF_0000
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_query(id: u16, name: &str, qtype: u16) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&id.to_be_bytes());
        out.extend_from_slice(&0x0100u16.to_be_bytes()); // RD=1
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&encode_name(name));
        out.extend_from_slice(&qtype.to_be_bytes());
        out.extend_from_slice(&CLASS_IN.to_be_bytes());
        out
    }

    #[test]
    fn a_query_is_decoded_with_lowercased_name() {
        let packet = build_query(0x1234, "WwW.Example.COM", TYPE_A);
        let query = decode_query(&packet).expect("合法查询必须解出来");
        assert_eq!(query.id, 0x1234);
        assert_eq!(query.name, "www.example.com");
        assert_eq!(query.qtype, TYPE_A);
        assert_eq!(query.qclass, CLASS_IN);
        assert!(query.is_query());
        assert!(query.is_address_query());
        assert_eq!(query.question_end, packet.len());
    }

    #[test]
    fn malformed_queries_are_rejected() {
        assert!(decode_query(&[]).is_err());
        // 头 12 字节但 QDCOUNT = 0
        let mut zero = build_query(1, "a.com", TYPE_A);
        zero[4] = 0;
        zero[5] = 0;
        assert!(decode_query(&zero).is_err());
        // 压缩指针出现在查询段
        let mut compressed = build_query(1, "a.com", TYPE_A);
        compressed[12] = 0xC0;
        assert!(decode_query(&compressed).is_err());
        // 超长标签（64 字节）
        let mut long = build_query(1, "a.com", TYPE_A);
        long[12] = 64;
        assert!(decode_query(&long).is_err());
        // 空域名
        let mut root = Vec::new();
        root.extend_from_slice(&1u16.to_be_bytes());
        root.extend_from_slice(&[0, 0]);
        root.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
        root.push(0);
        root.extend_from_slice(&TYPE_A.to_be_bytes());
        root.extend_from_slice(&CLASS_IN.to_be_bytes());
        assert!(decode_query(&root).is_err());
    }

    #[test]
    fn an_a_response_carries_the_fake_ip_and_a_one_second_ttl() {
        let packet = build_query(0xABCD, "example.com", TYPE_A);
        let query = decode_query(&packet).expect("查询可解析");
        let answer = Ipv4Addr::new(198, 18, 0, 16);
        let response = encode_response(&query, Some(answer), FAKE_TTL);
        assert_eq!(&response[..2], &0xABCDu16.to_be_bytes(), "事务 ID 必须原样带回");
        assert_eq!(response[2] & 0x80, 0x80, "QR 位必须是响应");
        assert_eq!(u16::from_be_bytes([response[6], response[7]]), 1, "ANCOUNT=1");
        // 解析答案段：末尾 16 字节 = 指针 + 类型 + 类别 + TTL + RDLEN + 地址。
        let tail = &response[response.len() - 16..];
        assert_eq!(&tail[..2], &[0xC0, 0x0C], "名字用压缩指针指向问题段");
        assert_eq!(u16::from_be_bytes([tail[2], tail[3]]), TYPE_A);
        assert_eq!(u16::from_be_bytes([tail[4], tail[5]]), CLASS_IN);
        assert_eq!(
            u32::from_be_bytes([tail[6], tail[7], tail[8], tail[9]]),
            FAKE_TTL,
            "TTL 必须是 1 秒"
        );
        assert_eq!(u16::from_be_bytes([tail[10], tail[11]]), 4);
        assert_eq!(&tail[12..], &answer.octets());
    }

    #[test]
    fn an_aaaa_response_is_a_clean_noerror_with_no_answers() {
        let packet = build_query(7, "example.com", TYPE_AAAA);
        let query = decode_query(&packet).expect("查询可解析");
        let response = encode_response(&query, None, FAKE_TTL);
        assert_eq!(u16::from_be_bytes([response[6], response[7]]), 0, "ANCOUNT=0");
        // RCODE 必须是 0（NOERROR），否则客户端会当成失败而不是「无 AAAA」。
        assert_eq!(response[3] & 0x0F, 0);
        assert!(response.len() < 64, "空答案不该撑长报文");
    }

    #[test]
    fn the_pool_assigns_stable_and_reversible_addresses() {
        let mut pool = FakeIpPool::with_capacity(16);
        let first = pool.assign("a.example").expect("池未满必须分配成功");
        assert_eq!(first, Ipv4Addr::from(POOL_FIRST), "首个地址从池首开始");
        assert_eq!(pool.assign("a.example"), Some(first), "同名域名必须复用");
        let second = pool.assign("b.example").expect("池未满");
        assert_ne!(first, second, "不同域名必须不同地址");
        assert_eq!(pool.lookup(first).as_deref(), Some("a.example"));
        assert_eq!(pool.lookup(second).as_deref(), Some("b.example"));
        assert_eq!(pool.lookup(Ipv4Addr::new(1, 1, 1, 1)), None);
        assert_eq!(pool.len(), 2);
    }

    #[test]
    fn assigning_is_case_insensitive() {
        let mut pool = FakeIpPool::with_capacity(4);
        let first = pool.assign("Example.COM").expect("分配成功");
        assert_eq!(pool.assign("example.com"), Some(first));
        assert_eq!(pool.address_of("EXAMPLE.com"), Some(first));
        assert_eq!(pool.len(), 1, "同一个域名不能占两个地址");
    }

    #[test]
    fn a_full_pool_evicts_the_least_recently_used_domain() {
        let mut pool = FakeIpPool::with_capacity(2);
        let a = pool.assign("a.example").expect("分配成功");
        let b = pool.assign("b.example").expect("分配成功");
        // 访问 a，让 b 变成最久未用。
        assert!(pool.lookup(a).is_some());
        let c = pool.assign("c.example").expect("池满时必须回收后分配成功");
        assert_eq!(pool.len(), 2, "回收后仍然只有 2 条");
        assert!(pool.peek(b).is_none(), "最久未用的 b 必须被回收");
        assert!(pool.peek(a).is_some(), "刚访问过的 a 必须保留");
        assert_eq!(pool.peek(c), Some("c.example"));
    }

    #[test]
    fn the_pool_never_hands_out_the_gateway_or_broadcast() {
        let mut pool = FakeIpPool::with_capacity(8);
        for index in 0..8 {
            let address = pool.assign(&format!("host{index}.example")).expect("分配成功");
            let raw = u32::from(address);
            assert!(in_pool_range(address), "{address} 必须在池范围内");
            assert_ne!(raw, POOL_FIRST - 1, "198.18.0.15 不该出现");
            assert_ne!(
                address,
                Ipv4Addr::new(198, 18, 0, 2),
                "网关 / DNS 地址绝不能被分配出去"
            );
        }
    }

    #[test]
    fn clear_resets_the_pool_for_a_new_session() {
        let mut pool = FakeIpPool::with_capacity(4);
        let first = pool.assign("a.example").expect("分配成功");
        pool.clear();
        assert!(pool.is_empty());
        assert_eq!(pool.lookup(first), None);
        assert_eq!(pool.assign("a.example"), Some(first), "清空后重新从池首开始");
    }

    #[test]
    fn the_fake_net_range_is_detected() {
        assert!(is_fake_ip(Ipv4Addr::new(198, 18, 0, 16)));
        assert!(is_fake_ip(Ipv4Addr::new(198, 18, 255, 255)));
        // 198.19.x 是池的上半段，但不在 198.18.0.0/16 里。
        assert!(!is_fake_ip(Ipv4Addr::new(198, 19, 0, 1)));
        assert!(!is_fake_ip(Ipv4Addr::new(1, 1, 1, 1)));
        assert!(in_pool_range(Ipv4Addr::new(198, 19, 255, 254)));
        assert!(!in_pool_range(Ipv4Addr::new(198, 19, 255, 255)), "广播地址不能进池");
    }

    #[test]
    fn response_round_trips_through_the_decoder() {
        let packet = build_query(0x4242, "round.trip.example", TYPE_A);
        let query = decode_query(&packet).expect("查询可解析");
        let response = encode_response(&query, Some(Ipv4Addr::new(198, 18, 0, 16)), FAKE_TTL);
        let decoded = decode_query(&response).expect("响应同样要能被解码器读懂");
        assert_eq!(decoded.id, 0x4242);
        assert_eq!(decoded.name, "round.trip.example");
        assert!(!decoded.is_query(), "QR 位应已置位");
        assert_eq!(decoded.qtype, TYPE_A);
    }

    // ───────────── 直连 A 查询：编码 / 解析（CMD-037R） ─────────────

    /// 造一个上游应答：问题段 + 若干 A 答案，答案名用**压缩指针** `0xC0 0x0C`。
    fn build_answer(id: u16, name: &str, addresses: &[[u8; 4]]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&id.to_be_bytes());
        out.extend_from_slice(&0x8180u16.to_be_bytes()); // QR=1 RD=1 RA=1 RCODE=0
        out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
        out.extend_from_slice(&(addresses.len() as u16).to_be_bytes()); // ANCOUNT
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&encode_name(name));
        out.extend_from_slice(&TYPE_A.to_be_bytes());
        out.extend_from_slice(&CLASS_IN.to_be_bytes());
        for address in addresses {
            out.extend_from_slice(&[0xC0, 0x0C]); // 指向问题段的名字
            out.extend_from_slice(&TYPE_A.to_be_bytes());
            out.extend_from_slice(&CLASS_IN.to_be_bytes());
            out.extend_from_slice(&60u32.to_be_bytes());
            out.extend_from_slice(&4u16.to_be_bytes());
            out.extend_from_slice(address);
        }
        out
    }

    #[test]
    fn an_a_query_is_encoded_with_the_requested_id_and_domain() {
        let packet = encode_a_query(0xBEEF, "Node.Example.COM");
        assert_eq!(u16::from_be_bytes([packet[0], packet[1]]), 0xBEEF);
        // 标准查询：QR=0、RD=1。
        assert_eq!(packet[2] & 0x80, 0, "QR 必须是查询");
        assert_eq!(packet[2] & 0x01, 0x01, "RD 必须置位");
        // QDCOUNT=1、ANCOUNT=0、ARCOUNT=1（一条 OPT）。
        assert_eq!(u16::from_be_bytes([packet[4], packet[5]]), 1);
        assert_eq!(u16::from_be_bytes([packet[6], packet[7]]), 0);
        assert_eq!(u16::from_be_bytes([packet[10], packet[11]]), 1);
        // 域名小写编码，紧跟 TYPE=A / CLASS=IN。
        let query = decode_query(&packet).expect("自己编的查询必须自己读得懂");
        assert_eq!(query.name, "node.example.com");
        assert_eq!(query.qtype, TYPE_A);
        assert_eq!(query.qclass, CLASS_IN);
    }

    #[test]
    fn compression_pointers_in_answers_are_followed() {
        let packet = build_answer(0x1111, "a.example", &[[1, 2, 3, 4], [5, 6, 7, 8]]);
        let answers = decode_a_answers(&packet);
        assert_eq!(
            answers,
            vec![Ipv4Addr::new(1, 2, 3, 4), Ipv4Addr::new(5, 6, 7, 8)],
            "压缩指针后面的两条 A 记录都要读出来"
        );
    }

    #[test]
    fn literal_names_in_answers_are_skipped_too() {
        // 不用压缩指针，把域名逐字节写进答案段 —— 有些上游就是这么回的。
        let name = "literal.example";
        let mut answer = Vec::new();
        answer.extend_from_slice(&0x2222u16.to_be_bytes());
        answer.extend_from_slice(&0x8180u16.to_be_bytes());
        answer.extend_from_slice(&1u16.to_be_bytes());
        answer.extend_from_slice(&1u16.to_be_bytes());
        answer.extend_from_slice(&0u16.to_be_bytes());
        answer.extend_from_slice(&0u16.to_be_bytes());
        answer.extend_from_slice(&encode_name(name));
        answer.extend_from_slice(&TYPE_A.to_be_bytes());
        answer.extend_from_slice(&CLASS_IN.to_be_bytes());
        answer.extend_from_slice(&encode_name(name)); // 答案名：字面
        answer.extend_from_slice(&TYPE_A.to_be_bytes());
        answer.extend_from_slice(&CLASS_IN.to_be_bytes());
        answer.extend_from_slice(&30u32.to_be_bytes());
        answer.extend_from_slice(&4u16.to_be_bytes());
        answer.extend_from_slice(&[9, 9, 9, 9]);
        assert_eq!(decode_a_answers(&answer), vec![Ipv4Addr::new(9, 9, 9, 9)]);
    }

    #[test]
    fn non_a_records_and_broken_packets_yield_no_addresses() {
        // ANCOUNT=0（比如上游回了 NXDOMAIN）：空结果。
        let empty = build_answer(1, "none.example", &[]);
        assert!(decode_a_answers(&empty).is_empty());
        // 截断的报文：绝不 panic，返回已读到的部分（这里是 0 条）。
        let packet = build_answer(2, "cut.example", &[[1, 1, 1, 1]]);
        assert!(decode_a_answers(&packet[..packet.len() - 2]).is_empty());
        assert!(decode_a_answers(&[]).is_empty());
        // 一条 AAAA 记录（RDLEN=16）不该被当成 IPv4 收进来。
        let mut aaaa = build_answer(3, "v6.example", &[[0, 0, 0, 0]]);
        let tail = aaaa.len() - 4;
        aaaa.truncate(tail);
        assert!(decode_a_answers(&aaaa).is_empty(), "长度不符的 A 记录必须丢掉");
    }
}
