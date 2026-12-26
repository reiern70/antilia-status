//! One check of a monitor: what it asked, and what came back.
//!
//! A check trusts nothing it is answered: it has one time limit for all it does, and reads a bounded part of the answer.
//! It connects through [`reach`] alone, never by a client that resolves a name by itself.

pub mod certificate;
pub mod dns;
pub mod http;
pub mod reach;
pub mod tcp;

use std::sync::Arc;
use std::time::Duration;

use rustls::crypto::CryptoProvider;
use tokio::time::timeout;

use crate::checks::http::Tls;
use crate::checks::reach::Policy;
use crate::monitor::{Kind, Monitor};
use crate::now;

/// What a check found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckResult {
    /// When the check began.
    pub checked_at: i64,
    pub up: bool,
    /// How long the answer took, of a check that went well.
    pub millis: Option<u32>,
    /// The HTTP status of the last answer.
    pub status: Option<u16>,
    /// Why it failed, in plain words, for the administrator alone. It never holds a URL's query, nor a password.
    pub reason: Option<String>,
    /// When the server's certificate ends.
    pub cert_expires_at: Option<i64>,
}

impl CheckResult {
    /// A check that began at `checked_at` and went well.
    pub fn up(checked_at: i64, millis: u32) -> Self {
        Self {
            checked_at,
            up: true,
            millis: Some(millis),
            status: None,
            reason: None,
            cert_expires_at: None,
        }
    }

    /// A check that began at `checked_at` and failed for `reason`.
    pub fn down(checked_at: i64, reason: impl Into<String>) -> Self {
        Self {
            checked_at,
            up: false,
            millis: None,
            status: None,
            reason: Some(reason.into()),
            cert_expires_at: None,
        }
    }
}

/// The cryptography of every TLS connection, named here alone: give it to `builder_with_provider`.
#[expect(
    deprecated,
    reason = "rustls prefers aws-lc-rs, which has post-quantum key exchange; ring has none"
)]
pub fn tls_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Makes the checks. Clones share what it keeps.
#[derive(Clone, Debug, Default)]
pub struct Checker {
    pub policy: Policy,
    pub tls: Tls,
}

impl Checker {
    /// Checks `monitor` once, within its time limit.
    pub async fn check(&self, monitor: &Monitor) -> CheckResult {
        let checked_at = now();
        let limit = Duration::from_secs(monitor.timeout_s.into());
        let check = async {
            match monitor.kind {
                Kind::Http => http::check(&self.policy, &self.tls, monitor, checked_at).await,
                Kind::Tcp => tcp::check(&self.policy, monitor, checked_at).await,
                Kind::Dns => dns::check(monitor, checked_at).await,
                Kind::Report => CheckResult::down(checked_at, "A job that reports is not asked."),
            }
        };
        timeout(limit, check)
            .await
            .unwrap_or_else(|_| CheckResult::down(checked_at, format!("No answer within {} s.", monitor.timeout_s)))
    }
}
