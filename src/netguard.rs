use std::collections::HashSet;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use windows::Win32::{
    NetworkManagement::IpHelper::{
        FreeMibTable, GetBestRoute2, GetIfEntry2, GetUnicastIpAddressTable, MIB_IF_ROW2, MIB_IPFORWARD_ROW2,
    },
    Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, IN6_ADDR, IN6_ADDR_0, IN_ADDR, IN_ADDR_0, SOCKADDR_IN, SOCKADDR_IN6,
        SOCKADDR_INET,
    },
};

#[derive(Debug)]
pub enum GuardError {
    Resolve(std::io::Error),
    Empty,
    TooMany,
    Route(u32),
    NonPublic(IpAddr),
}

impl fmt::Display for GuardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Resolve(e) => write!(f, "DNS resolution failed: {e}"),
            Self::Empty => write!(f, "DNS returned no addresses"),
            Self::TooMany => write!(f, "DNS returned more than 16 addresses"),
            Self::Route(code) => write!(f, "route lookup failed: {code}"),
            Self::NonPublic(ip) => write!(f, "non-public destination: {ip}"),
        }
    }
}
impl std::error::Error for GuardError {}

pub fn is_public(ip: IpAddr, allow_fake_ip: bool) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, d] = ip.octets();
            if a == 198 && (b == 18 || b == 19) {
                return allow_fake_ip;
            }
            !(a == 0
                || a == 10
                || a == 127
                || a >= 224
                || a == 100 && (64..=127).contains(&b)
                || a == 169 && b == 254
                || a == 172 && (16..=31).contains(&b)
                || a == 192 && b == 168
                || a == 192 && b == 0 && c == 0 && d != 9 && d != 10
                || a == 192 && b == 0 && c == 2
                || a == 198 && b == 51 && c == 100
                || a == 203 && b == 0 && c == 113)
        }
        IpAddr::V6(ip) => {
            let s = ip.segments();
            if s[..5] == [0, 0, 0, 0, 0] && s[5] == 0xffff || s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return is_public(
                    IpAddr::V4(Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8)),
                    false,
                );
            }
            let special_exception = s[0] == 0x2001
                && (s[1] == 1 && s[2..7] == [0; 5] && (s[7] == 1 || s[7] == 2)
                    || s[1] == 3
                    || s[1] == 4 && s[2] == 0x112
                    || s[1] & 0xfff0 == 0x20
                    || s[1] & 0xfff0 == 0x30);
            s[0] & 0xe000 == 0x2000
                && s[0] != 0x2002
                && !(s[0] == 0x2001 && s[1] == 0x0db8)
                && !(s[0] == 0x2001 && s[1] < 0x200 && !special_exception)
                && !(s[0] == 0x3fff && s[1] & 0xf000 == 0)
        }
    }
}

// Mirrors public_endpoints in the original: dedupe whole socket addresses (IPv6 scope and
// flowinfo included), then judge each entry in resolver order, range rules before the route.
/// Destination policy: public ranges per `is_public`, or — only for user-configured servers
/// (Subsonic on a LAN) — private/loopback ranges too. Cloud metadata (169.254.169.254) stays
/// blocked either way.
pub fn is_allowed_destination(ip: IpAddr, allow_fake_ip: bool, allow_private: bool) -> bool {
    if ip == IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)) {
        return false;
    }
    if !allow_private {
        return is_public(ip, allow_fake_ip);
    }
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, _, _] = ip.octets();
            a == 10
                || a == 127
                || a == 172 && (16..=31).contains(&b)
                || a == 192 && b == 168
                || a == 100 && (64..=127).contains(&b)
                || is_public(IpAddr::V4(ip), allow_fake_ip)
        }
        IpAddr::V6(ip) => {
            let s = ip.segments();
            s[0] & 0xfe00 == 0xfc00 || s[0] & 0xffc0 == 0xfe80 || is_public(IpAddr::V6(ip), allow_fake_ip)
        }
    }
}

fn check_addresses(
    addresses: impl IntoIterator<Item = SocketAddr>,
    allow_fake_ip: bool,
    allow_private: bool,
    routes_locally: impl Fn(IpAddr) -> Result<bool, GuardError>,
) -> Result<Vec<SocketAddr>, GuardError> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for address in addresses {
        if !seen.insert(address) {
            continue;
        }
        if seen.len() > 16 {
            return Err(GuardError::TooMany);
        }
        let ip = address.ip();
        if !is_allowed_destination(ip, allow_fake_ip, allow_private) || (!allow_private && routes_locally(ip)?) {
            return Err(GuardError::NonPublic(ip));
        }
        result.push(address);
    }
    if result.is_empty() {
        return Err(GuardError::Empty);
    }
    Ok(result)
}

/// Resolves `host` and returns the socket addresses safe to connect to, unchanged.
pub fn check_host(host: &str, port: u16, allow_fake_ip: bool) -> Result<Vec<SocketAddr>, GuardError> {
    check_host_private(host, port, allow_fake_ip, false)
}

pub fn check_host_private(
    host: &str,
    port: u16,
    allow_fake_ip: bool,
    allow_private: bool,
) -> Result<Vec<SocketAddr>, GuardError> {
    let resolved = (host, port).to_socket_addrs().map_err(GuardError::Resolve)?;
    check_addresses(resolved, allow_fake_ip, allow_private, routes_locally)
}

unsafe fn socket_ip(address: &SOCKADDR_INET) -> Option<IpAddr> {
    match address.si_family {
        AF_INET => Some(IpAddr::V4(Ipv4Addr::from(address.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes()))),
        AF_INET6 => Some(IpAddr::V6(std::net::Ipv6Addr::from(address.Ipv6.sin6_addr.u.Byte))),
        _ => None,
    }
}

fn local_addresses() -> Result<Vec<IpAddr>, GuardError> {
    unsafe {
        let mut table = std::ptr::null_mut();
        let status = GetUnicastIpAddressTable(AF_UNSPEC, &mut table);
        if status.0 != 0 {
            return Err(GuardError::Route(status.0));
        }
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        let result = rows.iter().filter_map(|row| socket_ip(&row.Address)).collect();
        FreeMibTable(table.cast());
        Ok(result)
    }
}

// `ip route get` exiting non-zero means "no route", which the original treats as not local.
// Here only the explicit no-route codes do; any other failure blocks the destination
// (stricter, fail closed), matching how the original handles exec/parse errors.
fn route_lookup_error(code: u32) -> Result<bool, GuardError> {
    match code {
        1168 | 1231 | 1232 => Ok(false),
        _ => Err(GuardError::Route(code)),
    }
}

fn routes_locally(ip: IpAddr) -> Result<bool, GuardError> {
    if local_addresses()?.contains(&ip) {
        return Ok(true);
    }
    let destination = match ip {
        IpAddr::V4(addr) => SOCKADDR_INET {
            Ipv4: SOCKADDR_IN {
                sin_family: AF_INET,
                sin_addr: IN_ADDR { S_un: IN_ADDR_0 { S_addr: u32::from_ne_bytes(addr.octets()) } },
                ..Default::default()
            },
        },
        IpAddr::V6(addr) => SOCKADDR_INET {
            Ipv6: SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                sin6_addr: IN6_ADDR { u: IN6_ADDR_0 { Byte: addr.octets() } },
                ..Default::default()
            },
        },
    };
    unsafe {
        let mut route = MIB_IPFORWARD_ROW2::default();
        let mut source = SOCKADDR_INET::default();
        // No interface pins the lookup to the system-wide best route. The docs ask for a LUID or
        // index; if a Windows build ever refuses that, the error fails closed instead of passing.
        let status = GetBestRoute2(None, 0, None, &destination, 0, &mut route, &mut source);
        if status.0 != 0 {
            return route_lookup_error(status.0);
        }
        let mut interface = MIB_IF_ROW2 { InterfaceIndex: route.InterfaceIndex, ..Default::default() };
        let status = GetIfEntry2(&mut interface);
        if status.0 != 0 {
            return Err(GuardError::Route(status.0));
        }
        Ok(interface.Type == 24)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn assigned_address_is_local() {
        let addresses = local_addresses().unwrap();
        let address = *addresses.iter().find(|ip| !ip.is_loopback()).unwrap_or(&addresses[0]);
        assert!(routes_locally(address).unwrap());
    }
    use super::*;
    #[test]
    fn missing_route_is_not_local() {
        for code in [1168, 1231, 1232] {
            assert!(!route_lookup_error(code).unwrap());
        }
        assert!(matches!(route_lookup_error(5), Err(GuardError::Route(5))));
    }
    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }
    #[test]
    fn ranges() {
        for s in [
            "0.1.2.3",
            "10.0.0.1",
            "127.0.0.1",
            "169.254.1.1",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "192.0.2.1",
            "198.51.100.1",
            "203.0.113.1",
            "198.18.0.1",
            "240.0.0.1",
            "::",
            "::1",
            "ff02::1",
            "fe80::1",
            "fec0::1",
            "fc00::1",
            "2001:db8::1",
            "::ffff:192.168.1.1",
            "::192.168.1.1",
            "2002:c0a8:101::1",
            "2001:0::3f57:fefe",
            "64:ff9b::192.168.1.1",
        ] {
            assert!(!is_public(ip(s), false), "{s}");
        }
        for s in ["8.8.8.8", "1.1.1.1", "2606:4700:4700::1111", "::ffff:8.8.8.8", "64:ff9b::8.8.8.8", "2001:1::1"] {
            assert!(is_public(ip(s), false), "{s}");
        }
        assert!(is_public(ip("198.19.255.255"), true));
        for s in ["::8.8.8.8", "2002:0808:0808::1", "2001:0::f7f7:f7f7", "64:ff9b:1::1", "3fff::1"] {
            assert!(!is_public(ip(s), false), "{s}");
        }
        for s in ["100.63.255.255", "100.128.0.0", "192.0.0.9", "192.0.0.10", "2001:3::1"] {
            assert!(is_public(ip(s), false), "{s}");
        }
        assert!(!is_public(ip("198.18.0.0"), false));
        assert!(!is_public(ip("198.18.0.0"), true));
        // Subsonic LAN opt-in: private ranges only with the flag, metadata never.
        assert!(!is_allowed_destination(ip("192.168.1.10"), false, false));
        assert!(is_allowed_destination(ip("192.168.1.10"), false, true));
        assert!(is_allowed_destination(ip("127.0.0.1"), false, true));
        assert!(!is_allowed_destination(ip("169.254.169.254"), false, true));
        assert!(is_allowed_destination(ip("8.8.8.8"), false, false));
        assert!(!is_public(ip("64:ff9b::198.18.0.1"), true));
        assert!(!is_public(ip("::ffff:198.18.0.1"), true));
    }
    #[test]
    fn answers() {
        let at = |s: &str| SocketAddr::new(ip(s), 443);
        let remote = |_: IpAddr| Ok(false);
        assert!(matches!(check_addresses([], false, false, remote), Err(GuardError::Empty)));
        assert!(matches!(
            check_addresses([at("8.8.8.8"), at("127.0.0.1")], false, false, remote),
            Err(GuardError::NonPublic(_))
        ));
        assert_eq!(check_addresses([at("8.8.8.8"), at("8.8.8.8")], false, false, remote).unwrap(), vec![at("8.8.8.8")]);
        assert!(matches!(
            check_addresses((1..=17).map(|n| at(&format!("8.8.8.{n}"))), false, false, remote),
            Err(GuardError::TooMany)
        ));
        // A public address that routes to this machine is rejected like the original's route check.
        let local = |ip: IpAddr| Ok(ip == "8.8.4.4".parse::<IpAddr>().unwrap());
        assert!(matches!(
            check_addresses([at("8.8.8.8"), at("8.8.4.4")], false, false, local),
            Err(GuardError::NonPublic(_))
        ));
        let scoped: SocketAddr = "[2606:4700:4700::1111%7]:443".parse().unwrap();
        assert_eq!(check_addresses([scoped], false, false, remote).unwrap(), vec![scoped]);
    }
}
