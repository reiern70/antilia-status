//! One check of a monitor: what it asked, and what came back.
//!
//! A check trusts nothing it is answered: it has one time limit for all it does, and reads a bounded part of the answer.
//! It connects through [`reach`] alone, never by a client that resolves a name by itself.

pub mod certificate;
pub mod dns;
pub mod http;
pub mod reach;
pub mod tcp;

use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use futures_util::FutureExt;
use rustls::crypto::CryptoProvider;
use tokio::time::timeout;

use crate::checks::http::Tls;
use crate::checks::reach::Policy;
use crate::monitor::Monitor;
use crate::now;
use crate::plugins::{Asked, Net, Outcome, Plugins};

/// What a check found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckResult {
    /// When the check began.
    pub checked_at: i64,
    pub up: bool,
    /// How long the answer took, of a check that went well.
    pub millis: Option<u32>,
    /// The status of the last answer, of what has one as HTTP.
    pub status: Option<u16>,
    /// Why it failed, in plain words, for the administrator alone. It never holds a URL's query, nor a password.
    pub reason: Option<String>,
    /// When something it saw ends, as the server's certificate.
    pub expires_at: Option<i64>,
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
            expires_at: None,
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
            expires_at: None,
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

/// What is told of a plugin that panicked.
pub const PLUGIN_FAILED: &str = "The plugin failed.";

/// Makes the checks. Clones share what it keeps.
#[derive(Clone, Debug, Default)]
pub struct Checker {
    pub policy: Policy,
    pub tls: Tls,
    pub plugins: Plugins,
}

impl Checker {
    /// Checks `monitor` once, within its time limit, with the settings its plugin declares now. A plugin that panics is
    /// one that cannot check: the other monitors go on, and this one is tried again when it is due.
    pub async fn check(&self, monitor: &Monitor) -> Outcome {
        let made = AssertUnwindSafe(self.check_or_panic(monitor)).catch_unwind().await;
        made.unwrap_or_else(|_| {
            // What it said, and where, was written by the panic itself. It may hold a secret, so it goes nowhere else.
            tracing::error!(
                "the plugin “{}” panicked as it checked monitor {}",
                monitor.kind,
                monitor.id
            );
            Outcome::CannotCheck(PLUGIN_FAILED.into())
        })
    }

    async fn check_or_panic(&self, monitor: &Monitor) -> Outcome {
        let plugin = match self.plugins.wait_for(&monitor.kind).await {
            Ok(plugin) => plugin,
            Err(why) => return Outcome::CannotCheck(why),
        };
        // A plugin of the folder may have been waited for.
        let checked_at = now();
        let declared = &plugin.about().settings;
        let settings = monitor.settings.as_declared(declared);
        // The reason names the setting and never has its value, which may be a secret of an older declaration.
        let unfit = |label: &str| {
            Outcome::CannotCheck(format!(
                "The setting “{label}” cannot be used as it is: open the monitor and save it again."
            ))
        };
        if let Some(setting) = settings.unfit(declared) {
            return unfit(&setting.label);
        }
        if let Err(wrong) = plugin.judge(&settings) {
            let label = declared.iter().find(|one| one.id == wrong.setting);
            return unfit(label.map_or(&wrong.setting, |setting| &setting.label));
        }
        let asked = Asked {
            settings: &settings,
            checked_at,
            timeout_s: monitor.timeout_s,
            net: Net::new(&self.policy, &self.tls),
        };
        timeout(asked.limit(), plugin.check(asked)).await.unwrap_or_else(|_| {
            let reason = format!("No answer within {} s.", monitor.timeout_s);
            Outcome::Found(CheckResult::down(checked_at, reason))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason(outcome: Outcome) -> String {
        match outcome {
            Outcome::CannotCheck(reason) => reason,
            Outcome::Found(result) => panic!("{result:?}"),
        }
    }

    #[tokio::test]
    async fn what_cannot_be_checked_is_no_failure_and_tells_no_value() {
        let checker = Checker::default();
        let http = checker.plugins.get("http").unwrap().about();
        let mut monitor = Monitor::new(http);
        monitor.settings.set("address", "https://example.com");

        let mut gone = monitor.clone();
        gone.kind = "gone".into();
        assert_eq!(reason(checker.check(&gone).await), "The plugin “gone” is not there.");

        for (id, value, label) in [
            ("address", "secret", "Address"),
            ("redirects", "secret", "Redirects followed, at most"),
            ("method", "secret", "Method"),
        ] {
            let mut unfit = monitor.clone();
            unfit.settings.set(id, value);
            let reason = reason(checker.check(&unfit).await);
            assert!(reason.contains(label) && !reason.contains("secret"), "{reason}");
        }
        monitor.settings.set("method", "HEAD");
        monitor.settings.set("contains", "secret");
        let reason = reason(checker.check(&monitor).await);
        assert!(
            reason.contains("Text the answer must hold") && !reason.contains("secret"),
            "{reason}"
        );
    }
}
