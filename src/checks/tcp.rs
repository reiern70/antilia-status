//! The TCP check. Issue #2.

use std::time::{Duration, Instant};

use crate::checks::CheckResult;
use crate::checks::reach::Policy;
use crate::monitor::{Monitor, port_address};

/// Checks that the port of `monitor` accepts a connection, which is closed at once: nothing is sent or read. The
/// response time includes finding the addresses of the name. The caller bounds its time.
pub async fn check(policy: &Policy, monitor: &Monitor, checked_at: i64) -> CheckResult {
    let (host, port) = match port_address(&monitor.address) {
        Ok(address) => address,
        Err(error) => return CheckResult::down(checked_at, error.to_string()),
    };
    let began = Instant::now();
    let limit = Duration::from_secs(monitor.timeout_s.into());
    match policy.connect(&host, port, limit).await {
        Ok(_connection) => {
            let millis = began.elapsed().as_millis().try_into().unwrap_or(u32::MAX);
            CheckResult::up(checked_at, millis)
        }
        Err(reason) => CheckResult::down(checked_at, reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::Kind;

    fn monitor(address: &str) -> Monitor {
        Monitor {
            address: address.into(),
            ..Monitor::new(Kind::Tcp)
        }
    }

    #[tokio::test]
    async fn an_address_without_a_port_is_down_and_says_why() {
        let result = check(&Policy::default(), &monitor("example.com"), 7).await;
        assert_eq!(
            result,
            CheckResult::down(7, "Write a host and a port, as example.com:5432.")
        );
    }

    #[tokio::test]
    async fn an_open_port_is_up_and_a_closed_one_is_down() {
        let policy = Policy::allowing("127.0.0.1").unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let monitor = monitor(&listener.local_addr().unwrap().to_string());

        let result = check(&policy, &monitor, 7).await;
        assert!(result.up && result.millis.is_some(), "{result:?}");
        assert_eq!((result.checked_at, result.reason), (7, None));

        drop(listener);
        let result = check(&policy, &monitor, 7).await;
        assert!(!result.up && result.millis.is_none(), "{result:?}");
        assert!(result.reason.is_some_and(|reason| !reason.is_empty()));
    }

    #[tokio::test]
    async fn an_address_the_policy_refuses_is_down_though_its_port_is_open() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let result = check(&Policy::default(), &monitor(&address), 7).await;
        assert!(!result.up && result.millis.is_none(), "{result:?}");
        assert!(result.reason.is_some_and(|reason| !reason.is_empty()));
    }
}
