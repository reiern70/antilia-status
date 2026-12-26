//! Which addresses the program may reach for an administrator, and the connections to them. Issue #4.
//!
//! Every connection of a check or of a webhook is made here, so that a name is resolved once, its addresses judged, and
//! the connection made to an address that was judged. Whoever follows a redirect calls [`Policy::connect`] again for
//! each hop, and goes through no proxy, which would resolve the name by itself. `clippy.toml` refuses the calls below
//! everywhere else.

#![allow(clippy::disallowed_methods, reason = "this is where the connections are made")]

use std::fmt;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::FromStr;
use std::time::Duration;

use tokio::net::{TcpStream, lookup_host};
use tokio::time::{Instant, timeout, timeout_at};
use url::Host;

/// How many addresses of one name are tried.
const MOST_ADDRESSES: usize = 8;

/// What the configuration allows. Private, link-local and metadata addresses are refused unless it names them.
#[derive(Clone, Debug, Default)]
pub struct Policy {
    allowed: Vec<Network>,
}

impl Policy {
    /// Reads the networks to allow besides the public ones, separated by commas or spaces: `10.0.0.0/8, fd00::/8,
    /// 127.0.0.1`. The metadata addresses of clouds and the IPv4 link-local ones are allowed one by one only, never by
    /// a network that holds them.
    pub fn allowing(networks: &str) -> Result<Self, String> {
        let allowed = networks
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|part| !part.is_empty())
            .map(str::parse)
            .collect::<Result<_, _>>()?;
        Ok(Self { allowed })
    }

    /// Connects to `host`, trying the addresses it may. The error is in plain words, for the administrator.
    pub async fn connect(&self, host: &Host, port: u16, limit: Duration) -> Result<TcpStream, String> {
        self.connect_by(host, port, limit, async |name: String| {
            Ok(lookup_host((name, port)).await?.collect())
        })
        .await
    }

    /// Connects to `host`, whose addresses `lookup` tells. It can be asked only once: a second answer could differ from
    /// the one that was judged.
    async fn connect_by<L>(&self, host: &Host, port: u16, limit: Duration, lookup: L) -> Result<TcpStream, String>
    where
        L: AsyncFnOnce(String) -> io::Result<Vec<SocketAddr>>,
    {
        let deadline = Instant::now() + limit;
        let found = match host {
            Host::Ipv4(ip) => vec![SocketAddr::from((*ip, port))],
            Host::Ipv6(ip) => vec![SocketAddr::from((*ip, port))],
            Host::Domain(name) => match timeout_at(deadline, lookup(name.clone())).await {
                Ok(Ok(found)) => found,
                Ok(Err(_)) => return Err(format!("The name {name} could not be resolved.")),
                Err(_) => return Err(format!("The name {name} was not resolved in time.")),
            },
        };
        let mut refusal = None;
        let mut addresses = Vec::new();
        for address in found {
            match self.judge(address.ip()) {
                Ok(()) if !addresses.contains(&address) => addresses.push(address),
                Ok(()) => {}
                Err(refused) => refusal = refusal.or(Some(refused)),
            }
        }
        addresses.truncate(MOST_ADDRESSES);

        let mut failure = match refusal {
            Some(refused) => refused.to_string(),
            None => format!("The name {host} has no address."),
        };
        let count = addresses.len() as u32;
        for (tried, address) in (0..count).zip(addresses) {
            // An address that never answers leaves the next ones their share of the time.
            let share = deadline.saturating_duration_since(Instant::now()) / (count - tried);
            failure = match timeout(share, TcpStream::connect(address)).await {
                Ok(Ok(stream)) => return Ok(stream),
                Ok(Err(error)) => format!("{host}, port {port}: {}.", in_words(&error)),
                Err(_) => format!("{host}, port {port}: no connection in time."),
            };
        }
        Err(failure)
    }

    /// Whether `ip` may be reached.
    fn judge(&self, ip: IpAddr) -> Result<(), Refused> {
        let ip = ip.to_canonical();
        if self.names(ip) {
            return Ok(());
        }
        let carried = carried(ip);
        if is_metadata(ip) || carried.is_some_and(|inner| is_metadata(inner) && !self.names(inner)) {
            return Err(Refused {
                ip,
                what: "a link-local or cloud metadata address",
            });
        }
        if self.allowed.iter().any(|network| network.holds(ip)) {
            return Ok(());
        }
        match carried {
            // How a network with IPv6 alone reaches the IPv4 internet.
            Some(inner) if NAT64.holds(ip) => self.judge(inner),
            _ if is_public(ip) => Ok(()),
            _ => Err(Refused {
                ip,
                what: "a private or reserved address",
            }),
        }
    }

    /// Whether the configuration names `ip` itself, not only a network that holds it.
    fn names(&self, ip: IpAddr) -> bool {
        self.allowed
            .iter()
            .any(|network| network.is_single() && network.holds(ip))
    }
}

/// The addresses of `name`, as this machine resolves it. Nothing connects to them.
pub async fn resolve(name: &str) -> io::Result<Vec<IpAddr>> {
    Ok(lookup_host((name, 0)).await?.map(|address| address.ip()).collect())
}

/// An address that may not be reached.
#[derive(Debug)]
struct Refused {
    ip: IpAddr,
    what: &'static str,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} is {}, which the configuration does not allow.",
            self.ip, self.what
        )
    }
}

/// The addresses that begin with the same `prefix` bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Network {
    base: IpAddr,
    prefix: u8,
}

impl Network {
    const fn v4(a: u8, b: u8, c: u8, prefix: u8) -> Self {
        Self {
            base: IpAddr::V4(Ipv4Addr::new(a, b, c, 0)),
            prefix,
        }
    }

    const fn v6(a: u16, b: u16, c: u16, prefix: u8) -> Self {
        Self {
            base: IpAddr::V6(Ipv6Addr::new(a, b, c, 0, 0, 0, 0, 0)),
            prefix,
        }
    }

    fn holds(&self, ip: IpAddr) -> bool {
        let prefix = u32::from(self.prefix);
        match (self.base, ip) {
            (IpAddr::V4(base), IpAddr::V4(ip)) => (base.to_bits() ^ ip.to_bits()).leading_zeros() >= prefix,
            (IpAddr::V6(base), IpAddr::V6(ip)) => (base.to_bits() ^ ip.to_bits()).leading_zeros() >= prefix,
            _ => false,
        }
    }

    fn is_single(&self) -> bool {
        self.prefix == bits(self.base)
    }
}

impl FromStr for Network {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let wrong = || format!("{text} is not a network, as 10.0.0.0/8, nor an address");
        let (base, prefix) = match text.split_once('/') {
            Some((base, prefix)) => (base, Some(prefix.parse::<u8>().map_err(|_| wrong())?)),
            None => (text, None),
        };
        let base: IpAddr = base.parse().map_err(|_| wrong())?;
        let network = match prefix {
            // An IPv4 address written as IPv6 is judged as IPv4.
            None => Self {
                base: base.to_canonical(),
                prefix: bits(base.to_canonical()),
            },
            Some(prefix) if prefix <= bits(base) && base.to_canonical() == base => Self { base, prefix },
            Some(_) => return Err(wrong()),
        };
        if !network.is_single() && network.prefix >= LINK_LOCAL.prefix && LINK_LOCAL.holds(network.base) {
            return Err(format!("{text}: link-local addresses are allowed one by one only"));
        }
        Ok(network)
    }
}

fn bits(ip: IpAddr) -> u8 {
    if ip.is_ipv4() { 32 } else { 128 }
}

/// Clouds answer on several of these, with the credentials of the machine.
const LINK_LOCAL: Network = Network::v4(169, 254, 0, 16);

/// IPv4 addresses for a network that has IPv6 alone.
const NAT64: Network = Network::v6(0x64, 0xff9b, 0, 96);

/// The metadata addresses that are not link-local: Alibaba Cloud, Oracle Cloud, Azure, AWS (two) and Google Cloud.
const METADATA: [IpAddr; 6] = [
    IpAddr::V4(Ipv4Addr::new(100, 100, 100, 200)),
    IpAddr::V4(Ipv4Addr::new(192, 0, 0, 192)),
    IpAddr::V4(Ipv4Addr::new(168, 63, 129, 16)),
    IpAddr::V6(Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254)),
    IpAddr::V6(Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x23)),
    IpAddr::V6(Ipv6Addr::new(0xfd20, 0xce, 0, 0, 0, 0, 0, 0x254)),
];

/// What the IANA registries of special addresses keep off the internet, or for a purpose of its own.
const RESERVED: [Network; 19] = [
    Network::v4(0, 0, 0, 8),
    Network::v4(10, 0, 0, 8),
    Network::v4(100, 64, 0, 10),
    Network::v4(127, 0, 0, 8),
    LINK_LOCAL,
    Network::v4(172, 16, 0, 12),
    Network::v4(192, 0, 0, 24),
    Network::v4(192, 0, 2, 24),
    Network::v4(192, 88, 99, 24),
    Network::v4(192, 168, 0, 16),
    Network::v4(198, 18, 0, 15),
    Network::v4(198, 51, 100, 24),
    Network::v4(203, 0, 113, 24),
    Network::v4(224, 0, 0, 4),
    Network::v4(240, 0, 0, 4),
    // Teredo and other protocols, documentation (two), and 6to4, which carries an IPv4 address.
    Network::v6(0x2001, 0, 0, 23),
    Network::v6(0x2001, 0xdb8, 0, 32),
    Network::v6(0x3fff, 0, 0, 20),
    Network::v6(0x2002, 0, 0, 16),
];

/// All of IPv6 that is given out to the internet.
const GLOBAL_V6: Network = Network::v6(0x2000, 0, 0, 3);

fn is_metadata(ip: IpAddr) -> bool {
    LINK_LOCAL.holds(ip) || METADATA.contains(&ip)
}

fn is_public(ip: IpAddr) -> bool {
    (ip.is_ipv4() || GLOBAL_V6.holds(ip)) && !RESERVED.iter().any(|network| network.holds(ip))
}

/// The IPv4 address that an IPv6 one leads to: NAT64, 6to4 and the old IPv4-compatible form.
fn carried(ip: IpAddr) -> Option<IpAddr> {
    let IpAddr::V6(v6) = ip else { return None };
    let bits = v6.to_bits();
    let inner = if NAT64.holds(ip) || bits >> 32 == 0 {
        bits as u32
    } else if v6.segments()[0] == 0x2002 {
        (bits >> 80) as u32
    } else {
        return None;
    };
    Some(Ipv4Addr::from_bits(inner).into())
}

fn in_words(error: &io::Error) -> &'static str {
    match error.kind() {
        ErrorKind::ConnectionRefused => "the connection was refused",
        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted => "the connection was closed at once",
        ErrorKind::TimedOut => "no connection in time",
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable => "there is no way to its address",
        _ => "no connection could be made",
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use tokio::net::TcpListener;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(5);

    fn may(policy: &Policy, ip: &str) -> bool {
        policy.judge(ip.parse().unwrap()).is_ok()
    }

    fn name() -> Host {
        Host::Domain("service.example".into())
    }

    #[test]
    fn public_addresses_may_be_reached() {
        for ip in [
            "1.1.1.1",
            "100.63.255.255",
            "100.128.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "192.0.1.1",
            "223.255.255.255",
            "2606:4700::1111",
            "2001:4860:4860::8888",
            "::ffff:1.1.1.1",
            "64:ff9b::1.1.1.1",
        ] {
            assert!(may(&Policy::default(), ip), "{ip}");
        }
    }

    #[test]
    fn other_addresses_are_refused() {
        for ip in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "100.100.100.200",
            "127.0.0.1",
            "127.255.0.1",
            "168.63.129.16",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.192",
            "192.168.1.1",
            "198.19.0.1",
            "203.0.113.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::127.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::10.0.0.1",
            "64:ff9b::169.254.169.254",
            "64:ff9b:1::1",
            "2001::1",
            "2001:db8::1",
            "2002:7f00:1::",
            "3fff::1",
            "fd00:ec2::254",
            "fe80::1",
            "fec0::1",
            "ff02::1",
        ] {
            assert!(!may(&Policy::default(), ip), "{ip}");
        }
    }

    #[test]
    fn the_configuration_allows_networks() {
        let policy = Policy::allowing("10.0.0.0/8, 127.0.0.1\nfd00::/8").unwrap();
        for ip in [
            "10.255.0.1",
            "127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::10.0.0.1",
            "fd12::1",
            "11.0.0.1",
        ] {
            assert!(may(&policy, ip), "{ip}");
        }
        for ip in ["127.0.0.2", "192.168.0.1", "::1", "fe80::1", "fd00:ec2::254"] {
            assert!(!may(&policy, ip), "{ip}");
        }
        assert!(Policy::allowing(" ").unwrap().allowed.is_empty());
    }

    #[test]
    fn a_metadata_address_is_allowed_by_its_own_name_only() {
        let all = Policy::allowing("0.0.0.0/0 ::/0").unwrap();
        assert!(may(&all, "192.168.0.1") && may(&all, "::1"));
        for ip in [
            "169.254.169.254",
            "100.100.100.200",
            "168.63.129.16",
            "fd00:ec2::254",
            "::ffff:169.254.169.254",
            "::169.254.169.254",
            "64:ff9b::169.254.169.254",
            "2002:a9fe:a9fe::",
        ] {
            assert!(!may(&all, ip), "{ip}");
        }
        let named = Policy::allowing("169.254.169.254").unwrap();
        assert!(may(&named, "169.254.169.254") && may(&named, "64:ff9b::169.254.169.254"));
        assert!(!may(&named, "169.254.170.2"));
    }

    #[test]
    fn a_network_that_cannot_be_read_is_an_error() {
        for wrong in [
            "10.0.0.0/33",
            "::/129",
            "10.0.0/8",
            "example.com",
            "10.0.0.0/",
            "/8",
            "::ffff:10.0.0.0/104",
        ] {
            assert!(Policy::allowing(wrong).is_err(), "{wrong}");
        }
        assert!(Policy::allowing("169.254.0.0/16").unwrap_err().contains("one by one"));
    }

    #[tokio::test]
    async fn an_address_is_judged_before_the_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        for host in ["127.0.0.1", "2130706433", "0x7f.1", "[::ffff:127.0.0.1]"] {
            let host = Host::parse(host).unwrap();
            let error = Policy::default().connect(&host, port, LIMIT).await.unwrap_err();
            assert!(error.contains("127.0.0.1 is a private"), "{error}");
        }
        assert!(timeout(Duration::from_millis(50), listener.accept()).await.is_err());

        let policy = Policy::allowing("127.0.0.1").unwrap();
        let stream = policy
            .connect(&Host::Ipv4(Ipv4Addr::LOCALHOST), port, LIMIT)
            .await
            .unwrap();
        assert_eq!(stream.peer_addr().unwrap().port(), port);
    }

    #[tokio::test]
    async fn a_name_leads_only_to_the_addresses_it_may() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open = listener.local_addr().unwrap();
        let private = SocketAddr::from(([10, 0, 0, 1], open.port()));

        let refused = Policy::default()
            .connect_by(&name(), open.port(), LIMIT, async |_| Ok(vec![private, open]))
            .await;
        assert!(refused.unwrap_err().starts_with("10.0.0.1 is a private"));

        // The refused address is passed over, not tried.
        let stream = Policy::allowing("127.0.0.1")
            .unwrap()
            .connect_by(&name(), open.port(), LIMIT, async |_| Ok(vec![private, open]))
            .await
            .unwrap();
        assert_eq!(stream.peer_addr().unwrap(), open);
    }

    #[tokio::test]
    async fn the_next_address_is_tried_after_a_failure() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open = listener.local_addr().unwrap();
        // Nothing listens on this port of the second loopback address.
        let closed = SocketAddr::from(([127, 0, 0, 2], open.port()));
        let policy = Policy::allowing("127.0.0.0/8").unwrap();

        let error = policy
            .connect_by(&name(), open.port(), LIMIT, async |_| Ok(vec![closed]))
            .await
            .unwrap_err();
        assert!(error.contains("refused"), "{error}");
        let stream = policy
            .connect_by(&name(), open.port(), LIMIT, async |_| Ok(vec![closed, open]))
            .await
            .unwrap();
        assert_eq!(stream.peer_addr().unwrap(), open);
    }

    #[tokio::test]
    async fn a_name_without_an_answer_fails_in_plain_words() {
        let policy = Policy::default();
        let none = policy.connect_by(&name(), 80, LIMIT, async |_| Ok(vec![])).await;
        assert_eq!(none.unwrap_err(), "The name service.example has no address.");
        let unknown = policy
            .connect_by(&name(), 80, LIMIT, async |_| Err(io::Error::other("unknown")))
            .await;
        assert_eq!(unknown.unwrap_err(), "The name service.example could not be resolved.");
        let slow = policy
            .connect_by(&name(), 80, Duration::from_millis(20), async |_| pending().await)
            .await;
        assert_eq!(slow.unwrap_err(), "The name service.example was not resolved in time.");
    }
}
