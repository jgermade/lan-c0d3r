//! Small network facts: MAC addresses, and the gateway's IPv4 routes and
//! neighbor (ARP) table, read from Linux's `/proc/net`. Elsewhere those
//! tables read as empty, and lan-coders falls back to the limited broadcast.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::FromStr;

/// A unicast Ethernet address.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct MacAddress(pub [u8; 6]);

impl fmt::Display for MacAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}")
    }
}

impl fmt::Debug for MacAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MacAddress({self})")
    }
}

impl FromStr for MacAddress {
    type Err = &'static str;

    /// Accepts `aa:bb:cc:dd:ee:ff`, `aa-bb-cc-dd-ee-ff`, `aabb.ccdd.eeff` and
    /// `aabbccddeeff`, in either case. Refuses multicast and all-zero
    /// addresses: neither can be a machine's network card.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let value = value.trim();
        let hex: String = match value.len() {
            17 if value.split([':', '-']).count() == 6 => value.split([':', '-']).collect(),
            14 if value.split('.').count() == 3 => value.split('.').collect(),
            12 => value.to_string(),
            _ => return Err("not a MAC address (such as aa:bb:cc:dd:ee:ff)"),
        };
        if hex.len() != 12 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("not a MAC address (such as aa:bb:cc:dd:ee:ff)");
        }
        let mut bytes = [0u8; 6];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).unwrap();
        }
        if bytes == [0; 6] {
            return Err("the all-zero MAC address belongs to no machine");
        }
        if bytes[0] & 1 == 1 {
            return Err("a multicast MAC address belongs to no machine");
        }
        Ok(MacAddress(bytes))
    }
}

/// One row of the IPv4 routing table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub interface: String,
    pub destination: Ipv4Addr,
    pub gateway: Ipv4Addr,
    pub mask: Ipv4Addr,
}

impl Route {
    /// A subnet the gateway is directly connected to (no router in between).
    pub fn is_connected_subnet(&self) -> bool {
        self.gateway.is_unspecified()
            && !self.mask.is_unspecified()
            && self.interface != "lo"
            && !self.destination.is_loopback()
    }

    pub fn contains(&self, address: Ipv4Addr) -> bool {
        u32::from(address) & u32::from(self.mask) == u32::from(self.destination)
    }

    pub fn broadcast(&self) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.destination) | !u32::from(self.mask))
    }
}

/// Parses `/proc/net/route`. Addresses there are hex dumps of the address in
/// network order, read as a native-endian integer.
pub fn parse_routes(content: &str) -> Vec<Route> {
    let address = |hex: &str| {
        u32::from_str_radix(hex, 16)
            .ok()
            .map(|v| Ipv4Addr::from(v.to_ne_bytes()))
    };
    content
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 8 {
                return None;
            }
            Some(Route {
                interface: fields[0].to_string(),
                destination: address(fields[1])?,
                gateway: address(fields[2])?,
                mask: address(fields[7])?,
            })
        })
        .collect()
}

/// The broadcast address of the connected subnet that holds `address`, the
/// most specific one if several do.
pub fn subnet_broadcast(routes: &[Route], address: Ipv4Addr) -> Option<Ipv4Addr> {
    routes
        .iter()
        .filter(|route| route.is_connected_subnet() && route.contains(address))
        .max_by_key(|route| u32::from(route.mask).count_ones())
        .map(Route::broadcast)
}

/// The broadcast addresses of every connected subnet.
pub fn connected_broadcasts(routes: &[Route]) -> Vec<Ipv4Addr> {
    let mut broadcasts: Vec<Ipv4Addr> = routes
        .iter()
        .filter(|route| route.is_connected_subnet())
        .map(Route::broadcast)
        .collect();
    broadcasts.sort();
    broadcasts.dedup();
    broadcasts
}

/// One complete entry of the neighbor (ARP) table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Neighbor {
    pub address: Ipv4Addr,
    pub mac: MacAddress,
    pub interface: String,
}

/// Parses `/proc/net/arp`, keeping complete entries (flag `0x2`) only.
pub fn parse_neighbors(content: &str) -> Vec<Neighbor> {
    content
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 6 {
                return None;
            }
            let flags = u32::from_str_radix(fields[2].trim_start_matches("0x"), 16).ok()?;
            if flags & 0x2 == 0 {
                return None;
            }
            Some(Neighbor {
                address: fields[0].parse().ok()?,
                mac: fields[3].parse().ok()?,
                interface: fields[5].to_string(),
            })
        })
        .collect()
}

/// How long a name lookup may take.
pub const RESOLVE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Resolves `host`, preferring IPv4: Wake-on-LAN and the neighbor table are
/// IPv4 only.
pub async fn resolve(host: &str, port: u16) -> Result<SocketAddr, String> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let lookup = tokio::time::timeout(RESOLVE_TIMEOUT, tokio::net::lookup_host((host, port)));
    let addresses: Vec<SocketAddr> = match lookup.await {
        Err(_) => return Err(format!("could not resolve {host} (timed out)")),
        Ok(Err(error)) => return Err(format!("could not resolve {host}: {error}")),
        Ok(Ok(addresses)) => addresses.collect(),
    };
    addresses
        .iter()
        .find(|address| address.is_ipv4())
        .or(addresses.first())
        .copied()
        .ok_or_else(|| format!("{host} has no address"))
}

/// The address this host uses to reach `target`: what the machine sees as
/// the gateway's address. Opening a UDP socket "towards" it only asks the
/// routing table; nothing is sent.
pub fn source_address(target: IpAddr) -> std::io::Result<IpAddr> {
    let bind: SocketAddr = match target {
        IpAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        IpAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
    };
    let socket = std::net::UdpSocket::bind(bind)?;
    socket.connect((target, 22))?;
    Ok(socket.local_addr()?.ip())
}

/// This host's name, as `uname -n` prints it, in lower case: `lan-coders`
/// if it cannot be read or is not a valid DNS label.
pub fn hostname() -> String {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(|| {
            std::process::Command::new("uname")
                .arg("-n")
                .output()
                .ok()
                .and_then(|output| String::from_utf8(output.stdout).ok())
        })
        .unwrap_or_default();
    let name = name.trim().to_ascii_lowercase();
    // macOS reports `name.local`; the `.local` name is added separately.
    let name = name.strip_suffix(".local").unwrap_or(&name).to_string();
    if is_dns_name(&name) {
        name
    } else {
        "lan-coders".into()
    }
}

/// A DNS name in lower case: labels of letters, digits and inner hyphens,
/// 1 to 63 characters each, 253 at most in all, no trailing dot.
pub fn is_dns_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}

/// The addresses this host has on its connected IPv4 subnets, the default
/// route's first, then loopback.
pub fn local_addresses() -> Vec<IpAddr> {
    let mut addresses = Vec::new();
    let mut add = |address: IpAddr| {
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    };
    // Any public address: the route to it is the default one.
    if let Ok(address) = source_address(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1))) {
        add(address);
    }
    for route in read_routes()
        .iter()
        .filter(|route| route.is_connected_subnet())
    {
        let first_host = Ipv4Addr::from(u32::from(route.destination) | 1);
        if let Ok(address) = source_address(IpAddr::V4(first_host)) {
            add(address);
        }
    }
    add(IpAddr::V4(Ipv4Addr::LOCALHOST));
    add(IpAddr::V6(Ipv6Addr::LOCALHOST));
    addresses
}

pub fn read_routes() -> Vec<Route> {
    std::fs::read_to_string("/proc/net/route")
        .map(|content| parse_routes(&content))
        .unwrap_or_default()
}

pub fn read_neighbors() -> Vec<Neighbor> {
    std::fs::read_to_string("/proc/net/arp")
        .map(|content| parse_neighbors(&content))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_names() {
        for name in ["pi", "pi-gate", "pi-gate.local", "a1.b2", &"a".repeat(63)] {
            assert!(is_dns_name(name), "{name}");
        }
        for name in [
            "",
            "Pi",
            "-pi",
            "pi-",
            "pi..local",
            "pi.local.",
            "pi_gate",
            "p i",
            &"a".repeat(64),
        ] {
            assert!(!is_dns_name(name), "{name}");
        }
        assert!(is_dns_name(&hostname()));
    }

    #[test]
    fn local_addresses_end_with_loopback() {
        let addresses = local_addresses();
        assert!(addresses.contains(&IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert_eq!(addresses.last(), Some(&IpAddr::V6(Ipv6Addr::LOCALHOST)));
    }

    #[test]
    fn mac_addresses_in_every_common_spelling() {
        let expected = MacAddress([0xaa, 0xbb, 0xcc, 0x0d, 0x0e, 0x0f]);
        for spelling in [
            "aa:bb:cc:0d:0e:0f",
            "AA:BB:CC:0D:0E:0F",
            "aa-bb-cc-0d-0e-0f",
            "aabb.cc0d.0e0f",
            "aabbcc0d0e0f",
            "  aa:bb:cc:0d:0e:0f ",
        ] {
            assert_eq!(spelling.parse::<MacAddress>(), Ok(expected), "{spelling}");
        }
        assert_eq!(expected.to_string(), "aa:bb:cc:0d:0e:0f");
    }

    #[test]
    fn mac_addresses_that_name_no_machine() {
        for bad in [
            "",
            "aa:bb:cc:dd:ee",
            "aa:bb:cc:dd:ee:ff:00",
            "gg:bb:cc:dd:ee:ff",
            "aa:bb:cc:dd:ee:f",
            "aabbccddeef",
            "00:00:00:00:00:00",
            "01:00:5e:00:00:01",
            "ff:ff:ff:ff:ff:ff",
        ] {
            assert!(bad.parse::<MacAddress>().is_err(), "{bad}");
        }
    }

    // Captured from a Raspberry Pi on Wi-Fi (little-endian), with a second,
    // routed subnet and a Docker bridge.
    const ROUTES: &str = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0
wlan0\t0001A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0
wlan0\t0000100A\t0201A8C0\t0003\t0\t0\t600\t0000FFFF\t0\t0\t0
docker0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0
lo\t0000007F\t00000000\t0001\t0\t0\t0\t000000FF\t0\t0\t0
";

    #[cfg(target_endian = "little")]
    #[test]
    fn routes_give_subnet_broadcasts() {
        let routes = parse_routes(ROUTES);
        assert_eq!(routes.len(), 5);
        assert_eq!(routes[1].destination, Ipv4Addr::new(192, 168, 1, 0));
        assert_eq!(routes[1].mask, Ipv4Addr::new(255, 255, 255, 0));
        assert_eq!(routes[0].gateway, Ipv4Addr::new(192, 168, 1, 1));

        let address = Ipv4Addr::new(192, 168, 1, 42);
        assert_eq!(
            subnet_broadcast(&routes, address),
            Some(Ipv4Addr::new(192, 168, 1, 255))
        );
        // 10.16.x.x is behind a router: no directed broadcast from here.
        assert_eq!(subnet_broadcast(&routes, Ipv4Addr::new(10, 16, 0, 5)), None);
        assert_eq!(
            connected_broadcasts(&routes),
            vec![
                Ipv4Addr::new(172, 17, 255, 255),
                Ipv4Addr::new(192, 168, 1, 255)
            ]
        );
    }

    #[test]
    fn routes_ignore_garbage() {
        assert!(parse_routes("").is_empty());
        assert!(
            parse_routes("header\nwlan0 zz 00000000 1 0 0 0 00FFFFFF\nshort line\n").is_empty()
        );
    }

    const ARP: &str = "\
IP address       HW type     Flags       HW address            Mask     Device
192.168.1.20     0x1         0x2         a4:b1:c1:00:11:22     *        wlan0
192.168.1.30     0x1         0x0         00:00:00:00:00:00     *        wlan0
192.168.1.1      0x1         0x6         10:20:30:40:50:60     *        wlan0
bad line
";

    #[test]
    fn the_source_address_towards_loopback_is_loopback() {
        let address = source_address("127.0.0.1".parse().unwrap()).unwrap();
        assert!(address.is_loopback(), "{address}");
    }

    #[tokio::test]
    async fn literals_resolve_without_a_lookup() {
        assert_eq!(
            resolve("10.1.2.3", 22).await.unwrap(),
            "10.1.2.3:22".parse().unwrap()
        );
        assert_eq!(
            resolve("::1", 22).await.unwrap(),
            "[::1]:22".parse().unwrap()
        );
    }

    #[test]
    fn neighbors_keep_complete_entries() {
        let neighbors = parse_neighbors(ARP);
        assert_eq!(neighbors.len(), 2);
        assert_eq!(neighbors[0].address, Ipv4Addr::new(192, 168, 1, 20));
        assert_eq!(neighbors[0].mac.to_string(), "a4:b1:c1:00:11:22");
        assert_eq!(neighbors[0].interface, "wlan0");
        assert_eq!(neighbors[1].address, Ipv4Addr::new(192, 168, 1, 1));
    }
}
