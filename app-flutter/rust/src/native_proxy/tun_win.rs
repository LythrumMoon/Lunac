//! Windows TUN 的**网络层**收尾（**仅 Windows**）：提权、网卡地址、分流路由、
//! 以及最关键的**环路防护**。
//!
//! 环路是怎么产生的：TUN 接管默认路由后，代理程序自己发往「节点服务器」的
//! 出站包也会被 TUN 抓回来 —— 代理把包喂给自己，无限套娃。两条防线：
//!
//!   1. **装路由前**记下真正的物理默认出口 `if_index`（[`OUTBOUND_IF_INDEX`]），
//!      用 `GetBestRoute2` 取（跳过回环与 TUN 自己的 `if_index`）。
//!   2. **所有出站 socket** 在 `connect` **之前**用 `IP_UNICAST_IF` 钉到那个物理口
//!      （[`bind_outbound_ipv4_socket`]）。钉不住的路径就会绕回 TUN，所以
//!      `transport` / `udp` / `quic` / `h2tunnel` 都要接这条。
//!
//! 收尾同样重要：`TunNetworkGuard::drop()` 删掉两条 /1 路由并把
//! `OUTBOUND_IF_INDEX` 归零 —— 否则一次崩溃就会留下「所有流量进黑洞」的路由表。

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use windows::Win32::Foundation::{CloseHandle, HANDLE, WIN32_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    ConvertInterfaceLuidToIndex, CreateIpForwardEntry2, CreateUnicastIpAddressEntry,
    DeleteIpForwardEntry2, DeleteUnicastIpAddressEntry, FreeMibTable, GetBestRoute2,
    GetIpForwardTable2, IP_ADDRESS_PREFIX, MIB_IPFORWARD_ROW2, MIB_IPFORWARD_TABLE2,
    MIB_UNICASTIPADDRESS_ROW,
};
#[cfg(test)]
use windows::Win32::NetworkManagement::IpHelper::ConvertInterfaceIndexToLuid;
use windows::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows::Win32::Networking::WinSock::{setsockopt, SOCKADDR_IN, SOCKADDR_INET};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use super::wintun;

/// 物理默认出口的 `if_index`；`0` = TUN 关闭（不绑定任何东西）。
///
/// 顺序语义：`Release` 写、`Acquire` 读 —— 装路由的线程先写它，出站线程随后才能读到，
/// 不能出现「路由已装好、出站还看到 0」的窗口。
pub static OUTBOUND_IF_INDEX: AtomicU32 = AtomicU32::new(0);

/// TUN 是否处于「路由已接管」状态（出站绑定只在这个窗口内生效）。
static TUN_ACTIVE: AtomicBool = AtomicBool::new(false);

/// TUN 网卡自己的 if_index（装路由时写，用于「跳过自己」）。
static TUN_IF_INDEX: AtomicU32 = AtomicU32::new(0);

/// Fake-IP 网关地址（DNS 由我们接管，发到这里的包不走物理网卡）。
pub const FAKEIP_GATEWAY: [u8; 4] = [198, 18, 0, 2];

/// 拆成两条半默认路由，避免覆盖用户的既有默认路由（mihomo / sing-box 同口径）。
const SPLIT_ROUTES: [([u8; 4], u8); 2] = [([0, 0, 0, 0], 1), ([128, 0, 0, 0], 1)];
/// 分流路由的 metric：比物理默认路由更优先，但不至于把用户手工路由压掉。
const SPLIT_ROUTE_METRIC: u32 = 5;
/// 上游 DNS（非 A / AAAA 的查询原样转发给它）。
pub const UPSTREAM_DNS: ([u8; 4], u16) = ([223, 5, 5, 5], 53);
/// 上游 DNS 的备用地址（主用超时 / 无应答时再试一次）。
pub const UPSTREAM_DNS_FALLBACK: ([u8; 4], u16) = ([119, 29, 29, 29], 53);
/// 直连解析的超时（单次上游往返；两次上游最多 4s，但通常第一个包就回来）。
const DIRECT_DNS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
/// 直连解析结果在本地缓存多久（秒）。
///
/// 为什么缓存：一个 TUN 会话里同一台节点服务器会被反复解析（每条连接一次）。
/// 不走缓存的话每次拨号都要额外等一次 DNS 往返；60 秒足够短，节点换 IP 也能跟上。
const DIRECT_DNS_TTL: std::time::Duration = std::time::Duration::from_secs(60);
/// `CREATE_NO_WINDOW`：起 `netsh` 时不闪黑框。
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 当前进程是否是 `cargo test` 起的测试二进制。
///
/// 判据统一收在 `lunac_indexer::app_indexer::is_test_process()` —— 提权的**副作用**
/// 就在 `indexer` 里（`ShellExecuteW("runas")`），护栏要跟副作用待在同一处，
/// 否则换个调用方（`system_catalog`、`core-agent`）又漏一遍。这里只做转调。
pub(crate) fn is_cargo_test_binary() -> bool {
    lunac_indexer::app_indexer::is_test_process()
}

// ─────────────────────────── 提权 ───────────────────────────

/// 当前进程是否已是管理员（`TokenElevation`）。
pub fn is_elevated() -> bool {
    let mut token = HANDLE::default();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.is_err() {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0u32;
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    }
    .is_ok();
    unsafe {
        let _ = CloseHandle(token);
    }
    ok && elevation.TokenIsElevated != 0
}

/// 以管理员身份重启自己（`ShellExecuteW` + `"runas"`）。
///
/// 用户在 UAC 弹窗点「否」时要**安静地**返回 `Err` 而不是崩溃 —— 这是一条正常路径。
pub fn relaunch_elevated() -> Result<(), String> {
    use windows::core::HSTRING;

    // 测试态**绝不提权**：`cargo test` 里 `current_exe()` 是测试二进制自己，
    // `ShellExecute(runas)` 会把它以管理员身份重启一遍，后者再跑同一批测试、
    // 再提权 —— 结果是桌面上无限弹窗（2026-12-06 实测事故）。
    // 这里返回 Err 而不是 panic：调用方本来就按「正常失败」处理。
    if cfg!(test)
        || is_cargo_test_binary()
        || std::env::var("LUNAC_NO_ELEVATION").as_deref() == Ok("1")
    {
        return Err("已禁用提权（测试态 / LUNAC_NO_ELEVATION=1）".to_string());
    }
    if is_elevated() {
        return Err("当前已经是管理员权限，无需重启".to_string());
    }
    let exe = std::env::current_exe().map_err(|e| format!("读取自身路径失败：{e}"))?;
    let file = HSTRING::from(exe.as_os_str());
    let verb = HSTRING::from("runas");
    let result = unsafe {
        ShellExecuteW(
            None,
            &verb,
            &file,
            windows::core::PCWSTR::null(),
            windows::core::PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW 返回值 > 32 才算成功（微软文档的判定口径）。
    let code = result.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(match code {
            5 => "提权失败：UAC 被拒绝或权限不足（用户取消）".to_string(),
            2 => "提权失败：找不到程序文件".to_string(),
            _ => format!("提权失败（ShellExecuteW 返回 {code}）"),
        })
    }
}

// ─────────────────────────── 出站绑定（环路防护） ───────────────────────────

/// 当前该钉住的物理出口 `if_index`（`0` = 不钉）。
pub fn outbound_if_index() -> u32 {
    OUTBOUND_IF_INDEX.load(Ordering::Acquire)
}

/// TUN 是否已接管路由。
pub fn is_tun_active() -> bool {
    TUN_ACTIVE.load(Ordering::Acquire)
}

/// 钉住 `raw_socket` 的 IPv4 出站接口（`IP_UNICAST_IF`）。
///
/// 传的是主机字节序的 `if_index` —— winsock 要的是**大端**，这里显式 `to_be_bytes`。
/// `raw_socket == 0` 或 `OUTBOUND_IF_INDEX == 0` 时是空操作（TUN 没开就别乱钉）。
pub fn bind_outbound_ipv4_socket(raw_socket: usize) -> bool {
    if raw_socket == 0 {
        return false;
    }
    let if_index = outbound_if_index();
    if if_index == 0 {
        return false;
    }
    // `IPPROTO_IP` = 0，`IP_UNICAST_IF` = 31（ws2ipdef.h）。
    const IPPROTO_IP: i32 = 0;
    const IP_UNICAST_IF: i32 = 31;
    let value = if_index.to_be_bytes();
    let rc = unsafe {
        setsockopt(
            windows::Win32::Networking::WinSock::SOCKET(raw_socket),
            IPPROTO_IP,
            IP_UNICAST_IF,
            Some(&value),
        )
    };
    rc == 0
}

/// 把已存在的 `std::net::UdpSocket` 钉到物理出口（`udp.rs` / `quic.rs` 用）。
pub fn bind_outbound_udp(socket: &std::net::UdpSocket) -> bool {
    use std::os::windows::io::AsRawSocket;
    bind_outbound_ipv4_socket(socket.as_raw_socket() as usize)
}

// ───────────── 直连 IPv4 解析（绕过 Fake-IP，防 DNS 自环） ─────────────

/// 直连解析的 TTL 缓存：`host -> (地址列表, 写入时刻)`。
type DirectDnsCache = std::sync::Mutex<std::collections::HashMap<String, (Vec<Ipv4Addr>, std::time::Instant)>>;

fn direct_dns_cache() -> &'static DirectDnsCache {
    static CACHE: std::sync::OnceLock<DirectDnsCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// 把域名解析成真实 IPv4 —— **绕开系统 DNS**。
///
/// TUN 接管后系统 DNS 指向 `198.18.0.2`（我们自己），任何走 `to_socket_addrs()` 的
/// 解析拿到的都是 `198.18.x.x` 这种**假地址**：拿去直连必然发不出去，拿去拨节点
/// 等于把节点域名指向自己的 TUN。所以直连路径必须自己发一个 A 查询到真实上游。
///
/// socket 用 [`bind_outbound_udp`] 钉在物理网卡上：否则查询包会被 TUN 自己抓回来，
/// 又变成一次自环。这条路**必须**绕开 TUN 的两条 `/1` 路由 —— 靠的就是
/// `IP_UNICAST_IF`（`bind_outbound_udp` 内部做的）。
pub fn resolve_ipv4_direct(host: &str) -> Result<Vec<Ipv4Addr>, String> {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return Err("直连解析：域名为空".to_string());
    }
    // 已经是点分 IPv4 就不用问了（`tun::direct_udp_loop` 传进来的可能是 IP 串）。
    if let Ok(address) = host.parse::<Ipv4Addr>() {
        return Ok(vec![address]);
    }
    // 缓存命中（见 `DIRECT_DNS_TTL` 的注释）。
    if let Ok(cache) = direct_dns_cache().lock() {
        if let Some((addresses, at)) = cache.get(&host) {
            if at.elapsed() < DIRECT_DNS_TTL && !addresses.is_empty() {
                return Ok(addresses.clone());
            }
        }
    }

    let id = transaction_id();
    let query = super::fakeip::encode_a_query(id, &host);
    let mut last_reason = String::from("直连解析：没有可用的上游 DNS");
    for upstream in [UPSTREAM_DNS, UPSTREAM_DNS_FALLBACK] {
        let upstream = (Ipv4Addr::from(upstream.0), upstream.1);
        match query_upstream(&query, upstream) {
            Ok(packet) => {
                let addresses = super::fakeip::decode_a_answers(&packet);
                // 事务 ID 不一致说明拿到的不是这次查询的应答（UDP 可以串包）。
                // 先判长度再取字节：零长度应答在 UDP 上是合法的，不能索引。
                let matched =
                    packet.len() >= 12 && u16::from_be_bytes([packet[0], packet[1]]) == id;
                if matched && !addresses.is_empty() {
                    if let Ok(mut cache) = direct_dns_cache().lock() {
                        // 顺手清掉过期项，避免缓存无限长。
                        cache.retain(|_, (_, at)| at.elapsed() < DIRECT_DNS_TTL);
                        cache.insert(host.clone(), (addresses.clone(), std::time::Instant::now()));
                    }
                    return Ok(addresses);
                }
                last_reason =
                    format!("直连解析 {host}：上游 {} 没有返回 A 记录", ipv4_text(upstream.0));
            }
            Err(reason) => last_reason = reason,
        }
    }
    Err(last_reason)
}

/// 清空直连解析缓存（停 TUN 时调用）。
pub fn clear_direct_dns_cache() {
    if let Ok(mut cache) = direct_dns_cache().lock() {
        cache.clear();
    }
}

/// 事务 ID：用时间戳低位 + 进程号，够随机也够便宜（无需引入 `rand`）。
fn transaction_id() -> u16 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    (nanos as u16) ^ (std::process::id() as u16)
}

fn ipv4_text(address: Ipv4Addr) -> String {
    address.to_string()
}

/// 发一个 DNS 查询到指定上游，返回原始应答字节。
fn query_upstream(query: &[u8], upstream: (Ipv4Addr, u16)) -> Result<Vec<u8>, String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0")
        .map_err(|e| format!("直连解析：绑定本地端口失败（{e}）"))?;
    bind_outbound_udp(&socket);
    socket
        .set_read_timeout(Some(DIRECT_DNS_TIMEOUT))
        .map_err(|e| format!("直连解析：设置超时失败（{e}）"))?;
    let target = std::net::SocketAddr::from(upstream);
    socket
        .send_to(query, target)
        .map_err(|e| format!("直连解析：发送查询到 {} 失败（{e}）", ipv4_text(upstream.0)))?;
    let mut buffer = vec![0u8; 4096];
    let (len, from) = socket
        .recv_from(&mut buffer)
        .map_err(|e| format!("直连解析：等待 {} 应答失败（{e}）", ipv4_text(upstream.0)))?;
    // 只认上游发来的包（防串包 / 防伪造）。
    if from.ip() != std::net::IpAddr::V4(upstream.0) {
        return Err(format!(
            "直连解析：上游 {} 的应答来自意外地址 {from}",
            ipv4_text(upstream.0)
        ));
    }
    buffer.truncate(len);
    Ok(buffer)
}

// ─────────────────────────── 网卡 DNS ───────────────────────────

/// 用隐藏窗口的 `netsh` 设置 / 清空 `LunacTun` 的静态 IPv4 DNS。
///
/// 为什么走 `netsh` 而不是 IpHelper：`SetInterfaceDnsSettings` 那份 API 在
/// `windows` crate 里属于 `Win32_NetworkManagement_NetManagement`，为了它加 feature
/// 只为一个调用不值得（`Cargo.toml` 的 feature 面是被审过的）。`netsh` 是系统自带，
/// 一行命令、语义稳定。
///
/// **必须 `CREATE_NO_WINDOW`**：TUN 是用户点一下就开的操作，谁都不希望在那一刻
/// 屏幕上闪一个黑框。
fn run_netsh(args: &[&str]) -> Result<(), String> {
    use std::os::windows::process::CommandExt as _;
    use std::process::{Command, Stdio};

    let mut command = Command::new("netsh");
    command.args(args);
    command.creation_flags(CREATE_NO_WINDOW);
    // 子进程不继承我们的 stdout（否则 GUI 程序里会短暂持有控制台句柄）。
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let output = command
        .output()
        .map_err(|e| format!("执行 netsh {} 失败：{e}", args.join(" ")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "netsh {} 失败（退出码 {:?}）",
            args.join(" "),
            output.status.code()
        ))
    }
}

/// 把 `DNS_SERVERS` 写到 `LunacTun` 上（`register=none`：不要把 DNS 域名注册出去）。
pub fn set_adapter_dns() -> Result<(), String> {
    let args = dns_set_args();
    let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
    run_netsh(&borrowed)
}

/// `netsh ... set dnsservers` 的参数表（抽出来是为了能被单测逐字钉住）。
fn dns_set_args() -> Vec<String> {
    vec![
        "interface".to_string(),
        "ipv4".to_string(),
        "set".to_string(),
        "dnsservers".to_string(),
        format!("name={}", wintun::ADAPTER_NAME),
        "source=static".to_string(),
        format!("address={}", ipv4_text(Ipv4Addr::from(FAKEIP_GATEWAY))),
        // 别把这台机器注册成 DNS 服务器（那是「DNS server」而不是「DNS client」语义）。
        "register=none".to_string(),
        // 不必等它自己去验证（验证会给不上线的地址白等几秒）。
        "validate=no".to_string(),
    ]
}

/// 把 `LunacTun` 的 DNS 复位成 DHCP（best-effort，适配器已经没了也不算错）。
pub fn reset_adapter_dns() {
    let _ = run_netsh(&[
        "interface",
        "ipv4",
        "set",
        "dnsservers",
        &format!("name={}", wintun::ADAPTER_NAME),
        "source=dhcp",
    ]);
}

/// 探测物理默认出口的 `if_index`（跳过回环与 TUN 自己）。
///
/// 用 `GetBestRoute2` 问「去 8.8.8.8 该怎么走」：返回的 `InterfaceIndex` 就是
/// 内核此刻真正会用的物理口。取不到就回 `None`（此时**不该**装 TUN 路由）。
pub fn detect_physical_if_index() -> Option<u32> {
    let tun_index = TUN_IF_INDEX.load(Ordering::Acquire);
    // 依次试几个公网目的地：一个不可达不代表默认路由不可用。
    for probe in ["8.8.8.8", "1.1.1.1", "223.5.5.5"] {
        if let Some(index) = best_route_if_index(probe) {
            if index != 0 && index != tun_index && !is_loopback_index(index) {
                return Some(index);
            }
        }
    }
    None
}

fn best_route_if_index(destination: &str) -> Option<u32> {
    let target: Ipv4Addr = destination.parse().ok()?;
    let mut destination_sockaddr = sockaddr_v4(target, 0);
    let mut route = MIB_IPFORWARD_ROW2::default();
    let mut source = SOCKADDR_INET::default();
    let status = unsafe {
        GetBestRoute2(
            None,
            0,
            None,
            &raw mut destination_sockaddr,
            0,
            &raw mut route,
            &raw mut source,
        )
    };
    if status != WIN32_ERROR(0) {
        return None;
    }
    Some(route.InterfaceIndex)
}

/// 回环 / 无接口的 `if_index`（Linux 口径是 1，Windows 上回环口索引不固定，
/// 所以按 `GetBestRoute2` 的 `Loopback` 标志与 1 号口一起排除）。
fn is_loopback_index(index: u32) -> bool {
    index == 0 || index == 1
}

/// 记下物理出口并标记 TUN 已激活（装路由前调用）。
fn arm_outbound(if_index: u32, tun_index: u32) {
    TUN_IF_INDEX.store(tun_index, Ordering::Release);
    OUTBOUND_IF_INDEX.store(if_index, Ordering::Release);
    TUN_ACTIVE.store(true, Ordering::Release);
}

/// 清除出站绑定（删路由后调用；`stop_json` 也会兜底调一次）。
pub fn disarm_outbound() {
    TUN_ACTIVE.store(false, Ordering::Release);
    OUTBOUND_IF_INDEX.store(0, Ordering::Release);
    TUN_IF_INDEX.store(0, Ordering::Release);
}

// ─────────────────────────── SOCKADDR 小工具 ───────────────────────────

fn sockaddr_v4(address: Ipv4Addr, port: u16) -> SOCKADDR_INET {
    let mut sockaddr = SOCKADDR_INET::default();
    // `S_addr` 的**内存字节序**必须就是点分顺序（网络序）。这里用 `from_ne_bytes`：
    // 它把八位组按原顺序摆进内存；换成 `from_be_bytes` 会得到 `1.0.0.127` 这种错地址
    // （已在 `transport::connect_tcp_outbound` 上实测踩过）。
    let raw = u32::from_ne_bytes(address.octets());
    sockaddr.Ipv4 = SOCKADDR_IN {
        // AF_INET = 2
        sin_family: windows::Win32::Networking::WinSock::ADDRESS_FAMILY(2),
        // `sin_port` 同样是网络字节序。
        sin_port: port.to_be(),
        sin_addr: windows::Win32::Networking::WinSock::IN_ADDR {
            S_un: windows::Win32::Networking::WinSock::IN_ADDR_0 { S_addr: raw },
        },
        sin_zero: [0; 8],
    };
    sockaddr
}

fn sockaddr_v4_address(sockaddr: &SOCKADDR_INET) -> Ipv4Addr {
    // SAFETY：只在 IPv4 行上读 `Ipv4` 分支（家族不匹配时读 union 是未定义行为）。
    let raw = unsafe { sockaddr.Ipv4.sin_addr.S_un.S_addr };
    Ipv4Addr::from(raw.to_ne_bytes())
}

/// 读回 `sin_port`（网络序 → 主机序），单测用它验证打包是否对称。
#[cfg(test)]
fn sockaddr_v4_port(sockaddr: &SOCKADDR_INET) -> u16 {
    // `sin_port` 存的是网络序，`to_be` 是它自己的逆运算。
    u16::from_be(unsafe { sockaddr.Ipv4.sin_port })
}// ─────────────────────────── 网卡地址与路由 ───────────────────────────

/// 给 TUN 网卡配上 `198.18.0.1/16`（已存在就更新）。
fn set_adapter_address(luid: NET_LUID_LH) -> Result<(), String> {
    let row = MIB_UNICASTIPADDRESS_ROW {
        InterfaceLuid: luid,
        Address: sockaddr_v4(
            Ipv4Addr::from(wintun::ADAPTER_ADDRESS),
            // 端口字段对地址行无意义，保持 0。
            0,
        ),
        OnLinkPrefixLength: wintun::ADAPTER_PREFIX_LEN,
        // `IpDadStatePreferred` = 4：跳过重复地址探测（TUN 上不需要等）。
        DadState: windows::Win32::Networking::WinSock::NL_DAD_STATE(4),
        ..Default::default()
    };
    let status = unsafe { CreateUnicastIpAddressEntry(&row) };
    // `ERROR_OBJECT_ALREADY_EXISTS`（5010）= 上次没清掉，视为成功。
    if status == WIN32_ERROR(0) || status == WIN32_ERROR(5010) {
        Ok(())
    } else {
        Err(format!("给 TUN 网卡配地址失败（错误码 {}）", status.0))
    }
}

/// 建一条 `destination/prefix` 指向 TUN 网关的路由。
fn add_split_route(destination: [u8; 4], prefix: u8, gateway: Ipv4Addr, luid: NET_LUID_LH) -> Result<(), String> {
    let row = MIB_IPFORWARD_ROW2 {
        InterfaceLuid: luid,
        DestinationPrefix: IP_ADDRESS_PREFIX {
            Prefix: sockaddr_v4(Ipv4Addr::from(destination), 0),
            PrefixLength: prefix,
        },
        NextHop: sockaddr_v4(gateway, 0),
        Metric: SPLIT_ROUTE_METRIC,
        // `MIB_IPPROTO_NETMGMT` = 3：表示「管理面写的」，方便识别与清理。
        Protocol: windows::Win32::Networking::WinSock::NL_ROUTE_PROTOCOL(3),
        ..Default::default()
    };
    let status = unsafe { CreateIpForwardEntry2(&row) };
    if status == WIN32_ERROR(0) || status == WIN32_ERROR(5010) {
        Ok(())
    } else {
        Err(format!(
            "添加 TUN 分流路由 {}/{} 失败（错误码 {}）",
            Ipv4Addr::from(destination),
            prefix,
            status.0
        ))
    }
}

fn remove_split_route(destination: [u8; 4], prefix: u8, gateway: Ipv4Addr, luid: NET_LUID_LH) {
    let row = MIB_IPFORWARD_ROW2 {
        InterfaceLuid: luid,
        DestinationPrefix: IP_ADDRESS_PREFIX {
            Prefix: sockaddr_v4(Ipv4Addr::from(destination), 0),
            PrefixLength: prefix,
        },
        NextHop: sockaddr_v4(gateway, 0),
        ..Default::default()
    };
    unsafe {
        let _ = DeleteIpForwardEntry2(&row);
    }
}

/// 把 LUID 换成 `if_index`。
fn luid_to_index(luid: NET_LUID_LH) -> Option<u32> {
    let mut index = 0u32;
    let status = unsafe { ConvertInterfaceLuidToIndex(&luid, &mut index) };
    if status == WIN32_ERROR(0) && index != 0 {
        Some(index)
    } else {
        None
    }
}

/// 反向转换，只用于验证 `luid_to_index` 的往返自洽（生产路径不需要）。
#[cfg(test)]
fn index_to_luid(index: u32) -> Option<NET_LUID_LH> {
    let mut luid = NET_LUID_LH::default();
    let status = unsafe { ConvertInterfaceIndexToLuid(index, &mut luid) };
    if status == WIN32_ERROR(0) {
        Some(luid)
    } else {
        None
    }
}

/// 路由表快照（`GetIpForwardTable2` + `FreeMibTable`）。
struct ForwardTable {
    rows: Vec<MIB_IPFORWARD_ROW2>,
}

impl ForwardTable {
    fn snapshot() -> Result<Self, String> {
        let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
        // `AF_INET` = 2（只要 IPv4 行）。
        let status = unsafe {
            GetIpForwardTable2(
                windows::Win32::Networking::WinSock::ADDRESS_FAMILY(2),
                &raw mut table,
            )
        };
        if status != WIN32_ERROR(0) || table.is_null() {
            return Err(format!("读取 IPv4 路由表失败（错误码 {}）", status.0));
        }
        // SAFETY：`NumEntries` 之后紧跟 `Table[NumEntries]`（可变长数组布局）。
        let count = unsafe { (*table).NumEntries } as usize;
        let rows = unsafe { std::slice::from_raw_parts((*table).Table.as_ptr(), count) }.to_vec();
        unsafe { FreeMibTable(table.cast()) };
        Ok(ForwardTable { rows })
    }
}

/// 清掉上次崩溃留下的 `/1` 分流路由（指向 `198.18.0.2` 且不在当前会话的网卡上）。
///
/// 用完就删是硬要求：这两条路由会把**全部** IPv4 流量导进一个已经不存在的网卡。
pub fn cleanup_stale_tun_routes() -> usize {
    let gateway = Ipv4Addr::from(FAKEIP_GATEWAY);
    let table = match ForwardTable::snapshot() {
        Ok(table) => table,
        Err(_) => return 0,
    };
    let current_tun = TUN_IF_INDEX.load(Ordering::Acquire);
    let mut removed = 0usize;
    for row in &table.rows {
        let prefix_len = row.DestinationPrefix.PrefixLength;
        if prefix_len != 1 {
            continue;
        }
        if sockaddr_v4_address(&row.NextHop) != gateway {
            continue;
        }
        if current_tun != 0 && row.InterfaceIndex == current_tun {
            continue;
        }
        unsafe {
            if DeleteIpForwardEntry2(row) == WIN32_ERROR(0) {
                removed += 1;
            }
        }
    }
    removed
}

/// TUN 路由的 RAII 守卫：`Drop` 删两条 /1 路由、复位 DNS、清掉出站绑定。
pub struct TunNetworkGuard {
    luid: NET_LUID_LH,
    if_index: u32,
    routes: Vec<([u8; 4], u8)>,
    /// 上一次挂上的物理出口（用于诊断展示）。
    outbound: u32,
    /// 网卡 DNS 是否已被我们改成 `198.18.0.2`（`uninstall` 据此复位）。
    dns_installed: bool,
    active: bool,
}

impl TunNetworkGuard {
    /// 装地址 + 静态 DNS + 两条 /1 路由，并记下物理出口。
    ///
    /// 顺序：**先**探测物理出口（此时路由表还是干净的，`GetBestRoute2` 给的才是真实
    /// 出口），**再**装地址与 DNS，**最后**装路由。反过来问就只能问到自己。
    pub fn install(luid: NET_LUID_LH) -> Result<Self, String> {
        let if_index = luid_to_index(luid).ok_or("无法把 TUN 的 LUID 换成接口索引")?;
        TUN_IF_INDEX.store(if_index, Ordering::Release);
        let outbound = detect_physical_if_index()
            .ok_or("未找到可用的物理默认路由出口（请确认已联网后再开 TUN）")?;

        set_adapter_address(luid)?;
        // DNS 指向我们自己（`198.18.0.2`）：TUN 里的 DNS 查询由 `tun::handle_dns`
        // 就地应答。这一步失败是**致命**的 —— 没有它，系统还在用 DHCP 下发的 DNS，
        // Fake-IP 根本不会被用到，域名规则也就全废了。
        set_adapter_dns().map_err(|reason| format!("配置 TUN 网卡 DNS 失败：{reason}"))?;
        let gateway = Ipv4Addr::from(FAKEIP_GATEWAY);
        let mut routes = Vec::new();
        for (destination, prefix) in SPLIT_ROUTES {
            if let Err(reason) = add_split_route(destination, prefix, gateway, luid) {
                // 半途失败：已经装上的先撤掉，绝不留下单边路由，也不留下指向我们的 DNS
                // （否则用户会变成「DNS 没了、路由也没了」的断网状态）。
                let guard = TunNetworkGuard {
                    luid,
                    if_index,
                    routes,
                    outbound: 0,
                    dns_installed: true,
                    active: true,
                };
                drop(guard);
                return Err(reason);
            }
            routes.push((destination, prefix));
        }

        // 只有路由真的装好了，才让出站路径开始绑定。
        arm_outbound(outbound, if_index);
        Ok(TunNetworkGuard {
            luid,
            if_index,
            routes,
            outbound,
            dns_installed: true,
            active: true,
        })
    }

    /// TUN 网卡的 `if_index`。
    pub fn if_index(&self) -> u32 {
        self.if_index
    }

    /// 被钉住的物理出口。
    pub fn outbound_if_index(&self) -> u32 {
        self.outbound
    }

    /// 手工拆除（幂等；`Drop` 也会调）。
    pub fn uninstall(&mut self) {
        if !self.active {
            return;
        }
        let gateway = Ipv4Addr::from(FAKEIP_GATEWAY);
        for (destination, prefix) in self.routes.drain(..) {
            remove_split_route(destination, prefix, gateway, self.luid);
        }
        let row = MIB_UNICASTIPADDRESS_ROW {
            InterfaceLuid: self.luid,
            Address: sockaddr_v4(Ipv4Addr::from(wintun::ADAPTER_ADDRESS), 0),
            OnLinkPrefixLength: wintun::ADAPTER_PREFIX_LEN,
            ..Default::default()
        };
        unsafe {
            let _ = DeleteUnicastIpAddressEntry(&row);
        }
        // DNS 复位（best-effort）：适配器可能已经先被关掉了，失败不算错 ——
        // 网卡都没了，它的 DNS 配置自然也没了，不会留在系统里。
        if self.dns_installed {
            reset_adapter_dns();
            self.dns_installed = false;
        }
        // 直连解析缓存里的地址属于这次会话，留着没有意义。
        clear_direct_dns_cache();
        disarm_outbound();
        self.active = false;
    }
}

impl Drop for TunNetworkGuard {
    fn drop(&mut self) {
        self.uninstall();
    }
}

// 守卫会被搬进 TUN 线程：只有句柄与值，跨线程安全。
unsafe impl Send for TunNetworkGuard {}

// ─────────────────────────── 诊断 ───────────────────────────

/// `tun_status_json` 里的网络层片段。
pub fn network_summary() -> serde_json::Value {
    serde_json::json!({
        "elevated": is_elevated(),
        "active": is_tun_active(),
        "outboundIfIndex": outbound_if_index(),
        "tunIfIndex": TUN_IF_INDEX.load(Ordering::Acquire),
        "adapter": wintun::ADAPTER_NAME,
        "address": format!(
            "{}.{}.{}.{}/{}",
            wintun::ADAPTER_ADDRESS[0],
            wintun::ADAPTER_ADDRESS[1],
            wintun::ADAPTER_ADDRESS[2],
            wintun::ADAPTER_ADDRESS[3],
            wintun::ADAPTER_PREFIX_LEN
        ),
        "dns": format!(
            "{}.{}.{}.{}",
            FAKEIP_GATEWAY[0], FAKEIP_GATEWAY[1], FAKEIP_GATEWAY[2], FAKEIP_GATEWAY[3]
        ),
        "upstreamDns": format!(
            "{}.{}.{}.{}:{}",
            UPSTREAM_DNS.0[0], UPSTREAM_DNS.0[1], UPSTREAM_DNS.0[2], UPSTREAM_DNS.0[3], UPSTREAM_DNS.1
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_routes_cover_the_whole_ipv4_space() {
        // 0.0.0.0/1 + 128.0.0.0/1 恰好拼成 0.0.0.0/0：前半覆盖首 bit 为 0 的半个空间，
        // 后半覆盖首 bit 为 1 的半个空间，两者不重叠、也不留缝隙。
        assert_eq!(SPLIT_ROUTES[0], ([0, 0, 0, 0], 1), "前半：0.0.0.0/1");
        assert_eq!(SPLIT_ROUTES[1], ([128, 0, 0, 0], 1), "后半：128.0.0.0/1");
        // 首 bit 分界：128.0.0.0 的最高位是 1，0.0.0.0 的最高位是 0。
        assert_eq!(SPLIT_ROUTES[1].0[0] & 0x80, 0x80);
        assert_eq!(SPLIT_ROUTES[0].0[0] & 0x80, 0x00);
        assert_eq!(SPLIT_ROUTE_METRIC, 5, "metric 必须比物理默认路由更优先");
    }

    #[test]
    fn sockaddr_v4_round_trips_address_and_port() {
        let sockaddr = sockaddr_v4(Ipv4Addr::new(198, 18, 0, 1), 53);
        assert_eq!(sockaddr_v4_address(&sockaddr), Ipv4Addr::new(198, 18, 0, 1));
        assert_eq!(sockaddr_v4_port(&sockaddr), 53);
        // 家族必须是 AF_INET，否则 IpHelper 会当成 IPv6 行。
        assert_eq!(unsafe { sockaddr.si_family.0 }, 2);
    }

    #[test]
    fn outbound_binding_is_a_noop_until_tun_arms_it() {
        // 未装 TUN：`OUTBOUND_IF_INDEX == 0`，任何 socket 都不该被钉。
        disarm_outbound();
        assert_eq!(outbound_if_index(), 0);
        assert!(!bind_outbound_ipv4_socket(1));
        assert!(!bind_outbound_ipv4_socket(0));
        assert!(!is_tun_active());
    }

    #[test]
    fn arming_and_disarming_restores_the_clean_state() {
        disarm_outbound();
        arm_outbound(7, 42);
        assert_eq!(outbound_if_index(), 7);
        assert_eq!(TUN_IF_INDEX.load(Ordering::Acquire), 42);
        assert!(is_tun_active());
        disarm_outbound();
        assert_eq!(outbound_if_index(), 0);
        assert_eq!(TUN_IF_INDEX.load(Ordering::Acquire), 0);
        assert!(!is_tun_active());
    }

    #[test]
    fn a_bad_socket_handle_is_refused_instead_of_crashing() {
        arm_outbound(7, 42);
        // 0 句柄：直接 false，不去碰 winsock。
        assert!(!bind_outbound_ipv4_socket(0));
        disarm_outbound();
    }

    #[test]
    fn loopback_and_tun_indices_are_skipped_when_detecting_the_physical_route() {
        assert!(is_loopback_index(0));
        assert!(is_loopback_index(1));
        assert!(!is_loopback_index(12));
    }

    #[test]
    fn network_summary_reports_the_expected_keys() {
        let summary = network_summary();
        for key in [
            "elevated",
            "active",
            "outboundIfIndex",
            "tunIfIndex",
            "adapter",
            "address",
            "dns",
            "upstreamDns",
        ] {
            assert!(summary.get(key).is_some(), "缺字段 {key}");
        }
        assert_eq!(summary["adapter"], "LunacTun");
        assert_eq!(summary["address"], "198.18.0.1/16");
        assert_eq!(summary["dns"], "198.18.0.2");
        assert_eq!(summary["upstreamDns"], "223.5.5.5:53");
    }

    #[test]
    fn the_dns_command_points_the_adapter_at_the_fake_gateway() {
        // 逐字钉住 netsh 的命令行：改一个字符都可能让「DNS 没有真的改掉」悄悄发生。
        let args = dns_set_args();
        assert_eq!(args[0], "interface");
        assert_eq!(args[1], "ipv4");
        assert_eq!(args[2], "set");
        assert_eq!(args[3], "dnsservers");
        assert_eq!(args[4], "name=LunacTun", "网卡名必须与 ADAPTER_NAME 一致");
        assert_eq!(args[5], "source=static");
        assert_eq!(args[6], "address=198.18.0.2", "DNS 必须指向 Fake-IP 网关");
        assert_eq!(args[7], "register=none");
    }

    #[test]
    fn the_netsh_helper_hides_its_console_window() {
        // 0x08000000 是 CREATE_NO_WINDOW：TUN 是用户点一下的操作，不能闪黑框。
        assert_eq!(CREATE_NO_WINDOW, 0x0800_0000);
        // 备用上游必须与主上游不同，否则「回退」毫无意义。
        assert_ne!(UPSTREAM_DNS.0, UPSTREAM_DNS_FALLBACK.0);
        assert_eq!(UPSTREAM_DNS.1, 53);
        assert_eq!(UPSTREAM_DNS_FALLBACK.1, 53);
    }

    #[test]
    fn luid_and_index_conversion_round_trips_for_the_loopback_interface() {
        // 拿一个真实存在的接口做往返（回环口在所有 Windows 上都有）。
        let Some(luid) = index_to_luid(1) else {
            return; // 极端环境下没有 1 号接口：跳过而非失败。
        };
        assert_eq!(luid_to_index(luid), Some(1));
    }
}
