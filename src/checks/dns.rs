//! The DNS check. Issue #2.
//!
//! It asks the system's resolver, as any program of this machine would, so the hosts file and the search domains count.
//! A name that ends in a dot is looked up as it is, without the search domains. Nothing connects to what it finds.

use std::io;
use std::net::IpAddr;
use std::time::Instant;

use bails::BoxFuture;
use url::Host;

use crate::checks::CheckResult;
use crate::monitor::Unreadable;
use crate::plugins::settings::{Setting, Settings};
use crate::plugins::{About, Asked, Outcome, Plugin, Results, Starts};

/// How many addresses a reason names: whoever answers for the name chooses how many there are.
const SHOWN: usize = 4;

/// The plugin of a name in DNS.
pub struct Dns(About);

impl Default for Dns {
    fn default() -> Self {
        Self(About {
            id: "dns".into(),
            name: "Name in DNS".into(),
            results: Results::Asked,
            settings: vec![
                Setting::text("address", "Name in DNS", 2000)
                    .required()
                    .example("example.com")
                    .read_by(|text| dns_name(text).map(drop)),
                Setting::text("expected_ip", "IP address it must have", 100)
                    .help("Leave it empty when any address will do.")
                    .read_by(|text| expected_ip(text).map(drop)),
            ],
            starts: Starts::ASKED,
            expires: None,
        })
    }
}

impl Plugin for Dns {
    fn about(&self) -> &About {
        &self.0
    }

    fn address(&self, settings: &Settings) -> String {
        settings.text("address").to_owned()
    }

    fn check<'a>(&'a self, asked: Asked<'a>) -> BoxFuture<'a, Outcome> {
        Box::pin(async move { Outcome::Found(check(asked).await) })
    }
}

/// Checks that the name resolves, and to the expected address if it has one. The caller bounds its time.
async fn check(asked: Asked<'_>) -> CheckResult {
    let (settings, checked_at) = (asked.settings, asked.checked_at);
    let read = (
        dns_name(settings.text("address")),
        expected_ip(settings.text("expected_ip")),
    );
    let (name, expected) = match read {
        (Ok(name), Ok(expected)) => (name, expected),
        (Err(error), _) | (_, Err(error)) => return CheckResult::down(checked_at, error.to_string()),
    };
    let began = Instant::now();
    let found = asked.net.resolve(&name).await;
    let millis = began.elapsed().as_millis().try_into().unwrap_or(u32::MAX);
    let judged = match found {
        Ok(found) => judge(&name, found.into_iter(), expected),
        Err(error) => Err(why_not_found(&name, &error)),
    };
    match judged {
        Ok(()) => CheckResult::up(checked_at, millis),
        Err(reason) => CheckResult::down(checked_at, reason),
    }
}

/// Whether the addresses `found` for `name` are a good answer, or why not.
fn judge(name: &str, found: impl Iterator<Item = IpAddr>, expected: Option<IpAddr>) -> Result<(), String> {
    let mut addresses: Vec<IpAddr> = found.map(|address| address.to_canonical()).collect();
    addresses.sort_unstable();
    addresses.dedup();
    if addresses.is_empty() {
        return Err(format!("{name} has no address."));
    }
    let Some(expected) = expected else { return Ok(()) };
    if addresses.contains(&expected) {
        return Ok(());
    }
    let shown: Vec<String> = addresses.iter().take(SHOWN).map(IpAddr::to_string).collect();
    let more = match addresses.len().saturating_sub(SHOWN) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    Err(format!(
        "{name} resolves to {}{more}, not to {expected}.",
        shown.join(", ")
    ))
}

/// Why the resolver found nothing for `name`. Rust gives its error as a text alone, which differs between C libraries.
pub fn why_not_found(name: &str, error: &io::Error) -> String {
    let text = error.to_string();
    // glibc's, then musl's.
    if text.contains("Temporary failure in name resolution") || text.contains("Try again") {
        format!("The name servers gave no answer for {name}.")
    } else {
        format!("{name} does not resolve to an address.")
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checks::http::Tls;
    use crate::checks::reach::Policy;
    use crate::plugins::Net;

    async fn check_of(address: &str, expected_ip: &str) -> CheckResult {
        let settings = Settings::default()
            .with("address", address)
            .with("expected_ip", expected_ip);
        let tls = Tls::with_roots(rustls::RootCertStore::empty());
        check(Asked {
            settings: &settings,
            checked_at: 7,
            timeout_s: 10,
            net: Net::new(&Policy::default(), &tls),
        })
        .await
    }

    fn addresses(texts: &[&str]) -> impl Iterator<Item = IpAddr> {
        let addresses: Vec<IpAddr> = texts.iter().map(|text| text.parse().unwrap()).collect();
        addresses.into_iter()
    }

    #[tokio::test]
    async fn a_name_that_resolves_is_up() {
        let result = check_of("localhost", "").await;
        assert!(result.up && result.millis.is_some(), "{result:?}");
        assert_eq!((result.checked_at, result.reason), (7, None));
    }

    #[tokio::test]
    async fn a_name_that_resolves_elsewhere_is_down() {
        let result = check_of("localhost", "192.0.2.1").await;
        assert!(!result.up && result.millis.is_none(), "{result:?}");
        let reason = result.reason.unwrap();
        assert!(reason.starts_with("localhost resolves to "), "{reason}");
        assert!(reason.ends_with(", not to 192.0.2.1."), "{reason}");
    }

    #[tokio::test]
    async fn settings_that_cannot_be_read_are_down() {
        for (address, expected_ip) in [("", ""), ("127.0.0.1", ""), ("localhost", "abc")] {
            let result = check_of(address, expected_ip).await;
            assert!(!result.up && result.reason.is_some(), "{result:?}");
        }
    }

    #[test]
    fn one_of_the_addresses_is_the_expected_one() {
        let expected = Some("192.0.2.2".parse().unwrap());
        assert_eq!(
            judge("a.test", addresses(&["192.0.2.1", "192.0.2.2"]), expected),
            Ok(())
        );
        assert_eq!(judge("a.test", addresses(&["::ffff:192.0.2.2"]), expected), Ok(()));
        assert_eq!(judge("a.test", addresses(&["2001:db8::1"]), None), Ok(()));
        assert_eq!(
            judge("a.test", addresses(&[]), None),
            Err("a.test has no address.".into())
        );
    }

    #[test]
    fn a_reason_names_a_few_addresses_once_each() {
        let expected = Some("192.0.2.9".parse().unwrap());
        assert_eq!(
            judge("a.test", addresses(&["192.0.2.1", "192.0.2.1"]), expected),
            Err("a.test resolves to 192.0.2.1, not to 192.0.2.9.".into())
        );
        let many = [
            "192.0.2.1",
            "192.0.2.2",
            "192.0.2.3",
            "192.0.2.4",
            "192.0.2.5",
            "192.0.2.6",
        ];
        assert_eq!(
            judge("a.test", addresses(&many), expected),
            Err("a.test resolves to 192.0.2.1, 192.0.2.2, 192.0.2.3, 192.0.2.4 and 2 more, not to 192.0.2.9.".into())
        );
    }

    #[test]
    fn a_silent_name_server_is_not_a_missing_name() {
        let reason = |text: &str| why_not_found("a.test", &io::Error::other(text.to_owned()));
        let silent = "The name servers gave no answer for a.test.";
        assert_eq!(
            reason("failed to lookup address information: Temporary failure in name resolution"),
            silent
        );
        assert_eq!(reason("failed to lookup address information: Try again"), silent);
        assert_eq!(
            reason("failed to lookup address information: Name or service not known"),
            "a.test does not resolve to an address."
        );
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
}
