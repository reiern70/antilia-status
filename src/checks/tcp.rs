//! The TCP check. Issue #2.

use std::time::Instant;

use bails::BoxFuture;
use url::Host;

use crate::checks::CheckResult;
use crate::monitor::Unreadable;
use crate::plugins::settings::{Setting, Settings};
use crate::plugins::{About, Asked, Outcome, Plugin, Results, Starts};

/// The plugin of a port.
pub struct Tcp(About);

impl Default for Tcp {
    fn default() -> Self {
        Self(About {
            id: "tcp".into(),
            name: "Port".into(),
            results: Results::Asked,
            settings: vec![
                Setting::text("address", "Host and port", 2000)
                    .required()
                    .example("example.com:5432")
                    .read_by(|text| port_address(text).map(drop)),
            ],
            starts: Starts::ASKED,
            expires: None,
        })
    }
}

impl Plugin for Tcp {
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

/// Checks that the port accepts a connection, which is closed at once: nothing is sent or read. The
/// response time includes finding the addresses of the name. The caller bounds its time.
async fn check(asked: Asked<'_>) -> CheckResult {
    let checked_at = asked.checked_at;
    let (host, port) = match port_address(asked.settings.text("address")) {
        Ok(address) => address,
        Err(error) => return CheckResult::down(checked_at, error.to_string()),
    };
    let began = Instant::now();
    match asked.net.connect(&host, port, asked.limit()).await {
        Ok(_connection) => {
            let millis = began.elapsed().as_millis().try_into().unwrap_or(u32::MAX);
            CheckResult::up(checked_at, millis)
        }
        Err(reason) => CheckResult::down(checked_at, reason),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checks::http::Tls;
    use crate::checks::reach::Policy;
    use crate::plugins::Net;

    async fn check_of(policy: &Policy, address: &str) -> CheckResult {
        let tls = Tls::with_roots(rustls::RootCertStore::empty());
        check(Asked {
            settings: &Settings::default().with("address", address),
            checked_at: 7,
            timeout_s: 10,
            net: Net::new(policy, &tls),
        })
        .await
    }

    #[tokio::test]
    async fn an_address_without_a_port_is_down_and_says_why() {
        let result = check_of(&Policy::default(), "example.com").await;
        assert_eq!(
            result,
            CheckResult::down(7, "Write a host and a port, as example.com:5432.")
        );
    }

    #[tokio::test]
    async fn an_open_port_is_up_and_a_closed_one_is_down() {
        let policy = Policy::allowing("127.0.0.1").unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();

        let result = check_of(&policy, &address).await;
        assert!(result.up && result.millis.is_some(), "{result:?}");
        assert_eq!((result.checked_at, result.reason), (7, None));

        drop(listener);
        let result = check_of(&policy, &address).await;
        assert!(!result.up && result.millis.is_none(), "{result:?}");
        assert!(result.reason.is_some_and(|reason| !reason.is_empty()));
    }

    #[tokio::test]
    async fn an_address_the_policy_refuses_is_down_though_its_port_is_open() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let result = check_of(&Policy::default(), &address).await;
        assert!(!result.up && result.millis.is_none(), "{result:?}");
        assert!(result.reason.is_some_and(|reason| !reason.is_empty()));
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
}
