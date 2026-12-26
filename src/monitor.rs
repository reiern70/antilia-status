//! What a monitor checks, and how its settings are read.

use std::fmt;
use std::net::IpAddr;
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};
use url::{Host, Url};

/// How a monitor asks its address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(rename_all = "lowercase")]
pub enum Kind {
    /// A request of a web address.
    #[default]
    Http,
    /// A connection to a port.
    Tcp,
    /// The addresses of a name.
    Dns,
    /// Nothing is asked: the job calls a secret address of this program when it is done.
    Report,
}

/// A monitor's settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct Monitor {
    /// The key the database gave it, `0` for one not saved yet.
    pub id: i64,
    /// Which version of the settings this is.
    pub revision: i64,
    pub name: String,
    pub kind: Kind,
    /// A URL over HTTP, `host:port` over TCP, a name over DNS, nothing for a job that reports.
    pub address: String,
    /// How often it is checked, or how often the job reports.
    pub interval_s: u32,
    /// The time limit of a check, or how late the job may report.
    pub timeout_s: u32,
    pub paused: bool,
    /// How many checks in a row fail before an incident opens.
    pub failures_to_open: u32,
    /// `GET` or `HEAD`. HTTP only.
    pub method: String,
    /// The statuses that are a good answer, as [`Statuses`] reads them. HTTP only.
    pub statuses: String,
    /// A text the answer must hold, or nothing. HTTP only.
    pub contains: String,
    /// How many redirects are followed. HTTP only.
    pub redirects: u32,
    /// Warn when the certificate has fewer days left. HTTP only.
    pub cert_days: u32,
    /// An address the name must resolve to, or nothing. DNS only.
    pub expected_ip: String,
    /// The secret in the address the job calls. A job that reports only.
    pub report_key: Option<String>,
    /// Whether the public page shows it.
    pub public: bool,
    /// The name the public page gives it, or nothing for its own.
    pub public_name: String,
    /// The group of the public page it is in, or nothing.
    pub public_group: String,
}

impl Monitor {
    /// The settings a new monitor starts from.
    pub fn new(kind: Kind) -> Self {
        // A job is a daily one until said otherwise, and a report that does not come tells enough at once. It may be
        // late by more than the hour a clock is set back in autumn, when a day has 25.
        let (interval_s, timeout_s, failures_to_open) = match kind {
            Kind::Report => (24 * 60 * 60, 2 * 60 * 60, 1),
            Kind::Http | Kind::Tcp | Kind::Dns => (60, 10, 3),
        };
        Self {
            id: 0,
            revision: 0,
            name: String::new(),
            kind,
            address: String::new(),
            interval_s,
            timeout_s,
            paused: false,
            failures_to_open,
            method: "GET".into(),
            statuses: "200-299".into(),
            contains: String::new(),
            redirects: 5,
            cert_days: 14,
            expected_ip: String::new(),
            report_key: None,
            public: false,
            public_name: String::new(),
            public_group: String::new(),
        }
    }

    /// The address without what may be a secret in it: a URL's query is left out.
    pub fn shown_address(&self) -> String {
        match (self.kind, Url::parse(&self.address)) {
            (Kind::Http, Ok(mut url)) => {
                if url.query().is_some() {
                    url.set_query(Some("…"));
                }
                url.as_str().replace("%E2%80%A6", "…")
            }
            _ => self.address.clone(),
        }
    }
}

/// Why a setting cannot be used, for the person who wrote it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable(pub &'static str);

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// Reads the address of an HTTP monitor.
pub fn web_address(text: &str) -> Result<Url, Unreadable> {
    let url = Url::parse(text.trim()).map_err(|_| Unreadable("Write the whole address, as https://example.com."))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Unreadable("The address starts with https:// or http://."));
    }
    if url.host().is_none() {
        return Err(Unreadable("Write the whole address, as https://example.com."));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Unreadable("Leave the user and the password out of the address."));
    }
    Ok(url)
}

/// Reads the address of a TCP monitor, `example.com:5432` or `[2001:db8::1]:5432`.
pub fn port_address(text: &str) -> Result<(Host, u16), Unreadable> {
    let wrong = Unreadable("Write a host and a port, as example.com:5432.");
    let (host, port) = text.trim().rsplit_once(':').ok_or(wrong)?;
    let host = Host::parse(host).map_err(|_| wrong)?;
    match port.parse() {
        Ok(port) if port != 0 => Ok((host, port)),
        _ => Err(wrong),
    }
}

/// Reads the address of a DNS monitor, a name as `example.com`. One in another script is given as DNS writes it, `xn--…`.
pub fn dns_name(text: &str) -> Result<String, Unreadable> {
    let wrong = Unreadable("Write a name alone, as example.com.");
    let name = match Host::parse(text.trim()) {
        Ok(Host::Domain(name)) => name,
        Ok(_) => return Err(Unreadable("Write a name, as example.com, not an IP address.")),
        Err(_) => return Err(wrong),
    };
    // A dot at the end says that the name is whole.
    let labels = name.strip_suffix('.').unwrap_or(&name);
    let readable = |label: &str| {
        (1..=63).contains(&label.len())
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    };
    if labels.len() <= 253 && labels.split('.').all(readable) {
        Ok(name)
    } else {
        Err(wrong)
    }
}

/// Reads the address a DNS monitor's name must resolve to; `None` when any will do.
pub fn expected_ip(text: &str) -> Result<Option<IpAddr>, Unreadable> {
    match text.trim() {
        "" => Ok(None),
        text => text
            .parse()
            .map(|address: IpAddr| Some(address.to_canonical()))
            .map_err(|_| Unreadable("Write one IP address, as 192.0.2.1 or 2001:db8::1, or nothing.")),
    }
}

/// The HTTP statuses a monitor takes as a good answer: `200-299, 401`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statuses(Vec<RangeInclusive<u16>>);

impl Statuses {
    pub fn parse(text: &str) -> Result<Self, Unreadable> {
        let wrong = Unreadable("Write statuses from 100 to 599, as 200-299, 401.");
        let status = |text: &str| match text.trim().parse::<u16>() {
            Ok(status) if (100..=599).contains(&status) => Ok(status),
            _ => Err(wrong),
        };
        text.split(',')
            .map(|part| {
                let (first, last) = part.split_once('-').unwrap_or((part, part));
                let (first, last) = (status(first)?, status(last)?);
                if first <= last { Ok(first..=last) } else { Err(wrong) }
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    pub fn contains(&self, status: u16) -> bool {
        self.0.iter().any(|range| range.contains(&status))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_are_numbers_and_ranges() {
        let statuses = Statuses::parse("200-299, 401").unwrap();
        assert!(statuses.contains(200) && statuses.contains(299) && statuses.contains(401));
        assert!(!statuses.contains(300) && !statuses.contains(400));
        for wrong in ["", "abc", "99", "600", "299-200", "200,", "200-"] {
            assert!(Statuses::parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_web_address_is_whole_and_without_a_password() {
        assert!(web_address(" https://example.com/health?x=1 ").is_ok());
        for wrong in [
            "",
            "example.com",
            "ftp://example.com",
            "https://",
            "https://ana:secret@example.com",
        ] {
            assert!(web_address(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_port_address_has_a_host_and_a_port() {
        assert_eq!(
            port_address("example.com:22"),
            Ok((Host::Domain("example.com".into()), 22))
        );
        assert!(matches!(port_address("[::1]:22"), Ok((Host::Ipv6(_), 22))));
        assert!(matches!(port_address("127.0.0.1:22"), Ok((Host::Ipv4(_), 22))));
        for wrong in [
            "example.com",
            "example.com:0",
            "example.com:70000",
            "::1:22",
            ":22",
            "a b:22",
        ] {
            assert!(port_address(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_dns_name_is_a_name_alone() {
        assert_eq!(dns_name(" Example.com "), Ok("example.com".into()));
        assert_eq!(dns_name("example.com."), Ok("example.com.".into()));
        assert_eq!(dns_name("münchen.example"), Ok("xn--mnchen-3ya.example".into()));
        assert!(dns_name("localhost").is_ok() && dns_name("_a.example.com").is_ok());
        let (long_label, long_name) = ("a".repeat(64), "a.".repeat(127) + "a");
        for wrong in [
            "",
            ".",
            "a..b",
            "a b",
            "*.example.com",
            "example.com:53",
            "https://example.com",
            "192.0.2.1",
            "[::1]",
            &long_label,
            &long_name,
        ] {
            assert!(dns_name(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn an_expected_address_is_one_or_none() {
        assert_eq!(expected_ip(" "), Ok(None));
        assert_eq!(expected_ip(" 192.0.2.1 "), Ok(Some("192.0.2.1".parse().unwrap())));
        assert_eq!(expected_ip("::ffff:192.0.2.1"), Ok(Some("192.0.2.1".parse().unwrap())));
        assert!(matches!(expected_ip("2001:db8::1"), Ok(Some(IpAddr::V6(_)))));
        for wrong in ["example.com", "192.0.2", "192.0.2.1, 192.0.2.2", "192.0.2.0/24"] {
            assert!(expected_ip(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_shown_address_has_no_query() {
        let monitor = Monitor {
            address: "https://example.com/health?token=secret".into(),
            ..Monitor::new(Kind::Http)
        };
        assert_eq!(monitor.shown_address(), "https://example.com/health?…");
    }
}
