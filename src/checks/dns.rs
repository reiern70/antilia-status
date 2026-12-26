//! The DNS check. Issue #2.
//!
//! It asks the system's resolver, as any program of this machine would, so the hosts file and the search domains count.
//! A name that ends in a dot is looked up as it is, without the search domains. Nothing connects to what it finds.

use std::io;
use std::net::IpAddr;
use std::time::Instant;

use tokio::net::lookup_host;

use crate::checks::CheckResult;
use crate::monitor::{Monitor, dns_name, expected_ip};

/// How many addresses a reason names: whoever answers for the name chooses how many there are.
const SHOWN: usize = 4;

/// Checks that the name of `monitor` resolves, and to the expected address if it has one. The caller bounds its time.
pub async fn check(monitor: &Monitor, checked_at: i64) -> CheckResult {
    let (name, expected) = match (dns_name(&monitor.address), expected_ip(&monitor.expected_ip)) {
        (Ok(name), Ok(expected)) => (name, expected),
        (Err(error), _) | (_, Err(error)) => return CheckResult::down(checked_at, error.to_string()),
    };
    let began = Instant::now();
    let found = lookup_host((name.as_str(), 0)).await;
    let millis = began.elapsed().as_millis().try_into().unwrap_or(u32::MAX);
    let judged = match found {
        Ok(found) => judge(&name, found.map(|address| address.ip()), expected),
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
fn why_not_found(name: &str, error: &io::Error) -> String {
    let text = error.to_string();
    // glibc's, then musl's.
    if text.contains("Temporary failure in name resolution") || text.contains("Try again") {
        format!("The name servers gave no answer for {name}.")
    } else {
        format!("{name} does not resolve to an address.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::Kind;

    fn monitor(address: &str, expected_ip: &str) -> Monitor {
        Monitor {
            address: address.into(),
            expected_ip: expected_ip.into(),
            ..Monitor::new(Kind::Dns)
        }
    }

    fn addresses(texts: &[&str]) -> impl Iterator<Item = IpAddr> {
        let addresses: Vec<IpAddr> = texts.iter().map(|text| text.parse().unwrap()).collect();
        addresses.into_iter()
    }

    #[tokio::test]
    async fn a_name_that_resolves_is_up() {
        let result = check(&monitor("localhost", ""), 7).await;
        assert!(result.up && result.millis.is_some(), "{result:?}");
        assert_eq!((result.checked_at, result.reason), (7, None));
    }

    #[tokio::test]
    async fn a_name_that_resolves_elsewhere_is_down() {
        let result = check(&monitor("localhost", "192.0.2.1"), 7).await;
        assert!(!result.up && result.millis.is_none(), "{result:?}");
        let reason = result.reason.unwrap();
        assert!(reason.starts_with("localhost resolves to "), "{reason}");
        assert!(reason.ends_with(", not to 192.0.2.1."), "{reason}");
    }

    #[tokio::test]
    async fn settings_that_cannot_be_read_are_down() {
        for wrong in [monitor("", ""), monitor("127.0.0.1", ""), monitor("localhost", "abc")] {
            let result = check(&wrong, 7).await;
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
}
