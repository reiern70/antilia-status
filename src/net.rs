//! Which addresses the checks may reach, and the connections to them.
//!
//! The server sits where a browser does not: next to the machines of its network, and to the metadata service of a
//! cloud, which gives credentials to whoever asks. So a name is resolved here, once, its addresses are judged, and the
//! connection goes to an address that was judged, never to the name again.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::time::timeout;
use url::Host;

/// The most addresses of a name that are tried.
const ADDRESSES: usize = 4;

/// Who may ask an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Any monitor.
    Public,
    /// A monitor that says its address is in a private network.
    Private,
    /// None: link-local addresses, among them the metadata services of the clouds, and those that name no machine.
    Never,
}

/// Who may ask `ip`.
pub fn reach(ip: IpAddr) -> Reach {
    match ip {
        IpAddr::V4(ip) => reach_v4(ip),
        IpAddr::V6(ip) => reach_v6(ip),
    }
}

fn reach_v4(ip: Ipv4Addr) -> Reach {
    match ip.octets() {
        // Azure's agent of each virtual machine has a public address.
        [0, ..] | [169, 254, ..] | [224..=255, ..] | [168, 63, 129, 16] => Reach::Never,
        [10, ..] | [127, ..] | [172, 16..=31, ..] | [192, 168, ..] | [100, 64..=127, ..] => Reach::Private,
        // Protocol assignments, documentation and benchmarks.
        [192, 0, 0 | 2, _] | [198, 18 | 19, ..] | [198, 51, 100, _] | [203, 0, 113, _] => Reach::Private,
        _ => Reach::Public,
    }
}

fn reach_v6(ip: Ipv6Addr) -> Reach {
    let v4 = |high: u16, low: u16| {
        let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
        reach_v4(Ipv4Addr::new(a, b, c, d))
    };
    match ip.segments() {
        [0, 0, 0, 0, 0, 0, 0, 1] => Reach::Private,
        // The IPv6 address of the metadata service of AWS.
        [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254] => Reach::Never,
        // IPv4 written as IPv6, mapped or compatible, and IPv4 behind NAT64 and 6to4: as the IPv4 address.
        [0, 0, 0, 0, 0, 0 | 0xffff, high, low] | [0x64, 0xff9b, 0, 0, 0, 0, high, low] => v4(high, low),
        [0x2002, high, low, ..] => v4(high, low),
        // Teredo tunnels, link-local and multicast.
        [0x2001, 0, ..] | [0xfe80..=0xfebf, ..] | [0xff00..=0xffff, ..] => Reach::Never,
        [0xfc00..=0xfdff, ..] | [0xfec0..=0xfeff, ..] | [0x2001, 0x0db8, ..] | [0x64, 0xff9b, 1, ..] => Reach::Private,
        _ => Reach::Public,
    }
}

/// Connects to `host`, trying its addresses in order, each for its share of `limit`. The error is for the
/// administrator.
pub async fn connect(host: &Host, port: u16, allow_private: bool, limit: Duration) -> Result<TcpStream, String> {
    let found: Vec<IpAddr> = match host {
        Host::Ipv4(ip) => vec![(*ip).into()],
        Host::Ipv6(ip) => vec![(*ip).into()],
        Host::Domain(name) => tokio::net::lookup_host((name.as_str(), port))
            .await
            .map_err(|_| format!("The name {name} was not found."))?
            .map(|address| address.ip())
            .collect(),
    };
    let mut allowed = Vec::new();
    for ip in &found {
        let may = match reach(*ip) {
            Reach::Public => true,
            Reach::Private => allow_private,
            Reach::Never => false,
        };
        if may && !allowed.contains(ip) {
            allowed.push(*ip);
        }
    }
    allowed.truncate(ADDRESSES);
    if allowed.is_empty() {
        return Err(if found.is_empty() {
            format!("The name {host} has no address.")
        } else if found.iter().any(|ip| reach(*ip) == Reach::Private) {
            format!("{host} is in a private network, which this check may not reach.")
        } else {
            format!("{host} has an address that is never checked.")
        });
    }

    let share = limit / u32::try_from(allowed.len()).unwrap_or(1);
    let mut first_error = None;
    for ip in allowed {
        let tried = timeout(share, TcpStream::connect(SocketAddr::new(ip, port))).await;
        match tried.unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into())) {
            Ok(stream) => return Ok(stream),
            Err(error) => first_error = first_error.or(Some(error)),
        }
    }
    let kind = first_error.map_or(io::ErrorKind::Other, |error| error.kind());
    Err(match kind {
        io::ErrorKind::ConnectionRefused => format!("{host} refused the connection to port {port}."),
        io::ErrorKind::TimedOut => format!("{host} did not take the connection to port {port} in time."),
        io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => format!("{host} cannot be reached."),
        _ => format!("The connection to {host}, port {port}, failed."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_judged_however_they_are_written() {
        for (ip, expected) in [
            ("93.184.216.34", Reach::Public),
            ("172.15.0.1", Reach::Public),
            ("172.32.0.1", Reach::Public),
            ("2606:2800:220:1::1", Reach::Public),
            ("::ffff:93.184.216.34", Reach::Public),
            ("127.0.0.1", Reach::Private),
            ("10.1.2.3", Reach::Private),
            ("172.16.0.1", Reach::Private),
            ("192.168.1.1", Reach::Private),
            ("100.64.0.1", Reach::Private),
            ("::1", Reach::Private),
            ("fd12::1", Reach::Private),
            ("::ffff:127.0.0.1", Reach::Private),
            ("64:ff9b::a00:1", Reach::Private),
            ("2002:7f00:1::", Reach::Private),
            ("0.0.0.0", Reach::Never),
            ("169.254.169.254", Reach::Never),
            ("168.63.129.16", Reach::Never),
            ("224.0.0.1", Reach::Never),
            ("255.255.255.255", Reach::Never),
            ("::", Reach::Never),
            ("fe80::1", Reach::Never),
            ("ff02::1", Reach::Never),
            ("fd00:ec2::254", Reach::Never),
            ("::ffff:169.254.169.254", Reach::Never),
            ("64:ff9b::a9fe:a9fe", Reach::Never),
            ("2002:a9fe:a9fe::", Reach::Never),
        ] {
            assert_eq!(reach(ip.parse().unwrap()), expected, "{ip}");
        }
    }
}
