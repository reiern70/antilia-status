//! What a plugin is: the one thing that knows a kind of monitor. `docs/plugins.md` tells how to write one, and
//! `docs/plugins-design.md` why it is so.
//!
//! The core knows no kind. It keeps the schedule, the time limit, the incidents, the alerts, the history and the policy
//! of private addresses, and asks the [`Plugin`] of a monitor for the rest.
//!
//! To compile one in, write it as [`checks::tcp`](crate::checks::tcp) is, and name it in [`Plugins::built_in`].

/// Compiles the example of the guide.
#[cfg(doctest)]
#[doc = include_str!("../../docs/plugins.md")]
struct Guide;

pub mod confine;
pub mod folder;
mod last_words;
pub mod program;
pub mod protocol;
pub mod settings;
#[cfg(feature = "wasm")]
pub mod wasm;

use std::collections::HashSet;
use std::fmt;
use std::io;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use bails::BoxFuture;
use bytes::Bytes;
use http_body_util::Full;
use hyper::Request;
use tokio::net::TcpStream;
use url::{Host, Url};

use crate::checks::http::{self, Tls};
use crate::checks::reach::{self, Policy};
use crate::checks::{CheckResult, dns, tcp};
use crate::figures::DAY;
use crate::monitor::Monitor;
use crate::plugins::folder::Folder;
use crate::plugins::settings::{Setting, Settings};

/// One kind of thing to monitor.
pub trait Plugin: Send + Sync + 'static {
    /// What it is and which settings it takes, the same for as long as the program runs.
    fn about(&self) -> &About;

    /// What the pages show as the address of a monitor with `settings`. It never holds a secret.
    fn address(&self, settings: &Settings) -> String;

    /// What no setting can tell alone. Each was judged by itself before.
    fn judge(&self, _settings: &Settings) -> Result<(), Wrong> {
        Ok(())
    }

    /// Checks once. The caller bounds its time, by dropping it. Never called when the results [come in](Results).
    ///
    /// Its connections are those of [`Asked::net`], and no others: that is what keeps it to the addresses the
    /// configuration allows. `clippy.toml` refuses the usual ways around it.
    fn check<'a>(&'a self, asked: Asked<'a>) -> BoxFuture<'a, Outcome>;
}

/// What a plugin says of itself.
#[derive(Clone, Debug)]
pub struct About {
    /// Kept with each of its monitors, so it never changes.
    pub id: String,
    /// What the pages call it: `Web address`.
    pub name: String,
    pub results: Results,
    /// In the order of the form.
    pub settings: Vec<Setting>,
    pub starts: Starts,
    pub expires: Option<Expires>,
}

/// Where the results of a monitor come from. It also says what its interval and its time limit are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Results {
    /// The scheduler asks for one at each interval, and waits for it as long as the time limit.
    Asked,
    /// They are reported at a secret address, which the core makes: one in each interval, late by the time limit at
    /// most.
    ComeIn,
}

/// What a new monitor has until said otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Starts {
    pub interval_s: u32,
    pub timeout_s: u32,
    pub failures_to_open: u32,
}

impl Starts {
    /// Each minute, as most that is asked.
    pub const ASKED: Self = Self {
        interval_s: 60,
        timeout_s: 10,
        failures_to_open: 3,
    };
}

/// Something that ends at a time the checks tell, and is warned of before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expires {
    /// What it is, within a sentence: `certificate`.
    pub what: String,
    /// The number setting with the days before its end from which it is warned of.
    pub days: String,
}

/// What a check is made with.
#[derive(Clone, Copy)]
pub struct Asked<'a> {
    /// As the plugin declares them now, and each within its limits.
    pub settings: &'a Settings,
    /// When the check began.
    pub checked_at: i64,
    pub timeout_s: u32,
    pub net: Net<'a>,
}

impl Asked<'_> {
    /// How long the check may take.
    pub fn limit(&self) -> Duration {
        Duration::from_secs(self.timeout_s.into())
    }
}

/// The connections a check may make.
#[derive(Clone, Copy)]
pub struct Net<'a> {
    policy: &'a Policy,
    tls: &'a Tls,
}

impl<'a> Net<'a> {
    pub fn new(policy: &'a Policy, tls: &'a Tls) -> Self {
        Self { policy, tls }
    }

    /// Connects to `host`, if the configuration allows its address. The error is in plain words.
    pub async fn connect(&self, host: &Host, port: u16, limit: Duration) -> Result<TcpStream, String> {
        self.policy.connect(host, port, limit).await
    }

    /// The same, over TLS if it is to be `secure`: see [`http::open`].
    #[cfg(feature = "wasm")]
    pub(crate) async fn open(
        &self,
        host: &Host,
        port: u16,
        secure: bool,
        limit: Duration,
    ) -> Result<http::Opened, http::Failure> {
        let secure = secure.then(|| (self.tls, Vec::new()));
        http::open(self.policy, secure, host, port, limit).await
    }

    /// Sends `request` to `url` and follows no redirect: see [`http::exchange`].
    pub(crate) async fn request(
        &self,
        url: &Url,
        request: Request<Full<Bytes>>,
        limit: Duration,
    ) -> Result<http::Answer, http::Failure> {
        http::exchange(self.policy, self.tls, url, request, limit).await
    }

    /// The addresses of `name`, as this machine resolves it. They are to be looked at: connect by the name.
    pub async fn resolve(&self, name: &str) -> io::Result<Vec<IpAddr>> {
        reach::resolve(name).await
    }
}

/// How a check ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It tells of the service, good or bad.
    Found(CheckResult),
    /// It could not be made, for this reason. That says nothing of the service: no failure is counted.
    CannotCheck(String),
}

/// Why settings cannot be used together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrong {
    /// The setting to change.
    pub setting: String,
    pub text: String,
}

/// A job that reports by itself, whose results come in.
struct Report(About);

impl Default for Report {
    fn default() -> Self {
        Self(About {
            id: "report".into(),
            name: "Job that reports".into(),
            results: Results::ComeIn,
            settings: Vec::new(),
            // A job is a daily one until said otherwise, and a report that does not come tells enough at once.
            starts: Starts {
                interval_s: 24 * 60 * 60,
                timeout_s: 60 * 60,
                failures_to_open: 1,
            },
            expires: None,
        })
    }
}

impl Plugin for Report {
    fn about(&self) -> &About {
        &self.0
    }

    fn address(&self, _settings: &Settings) -> String {
        "A job that reports".into()
    }

    fn check<'a>(&'a self, _asked: Asked<'a>) -> BoxFuture<'a, Outcome> {
        Box::pin(async { Outcome::CannotCheck("A job that reports is not asked.".into()) })
    }
}

/// The plugins there are, in the order the pages offer them. Clones share them.
#[derive(Clone)]
pub struct Plugins {
    compiled_in: Arc<[Arc<dyn Plugin>]>,
    folder: Arc<Folder>,
}

impl Default for Plugins {
    fn default() -> Self {
        Self::built_in()
    }
}

impl fmt::Debug for Plugins {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.iter().map(|plugin| &plugin.about().id))
            .finish()
    }
}

impl Plugins {
    /// Those that are compiled in.
    pub fn built_in() -> Self {
        Self::of(vec![
            Arc::new(http::Http::default()),
            Arc::new(tcp::Tcp::default()),
            Arc::new(dns::Dns::default()),
            Arc::new(Report::default()),
        ])
    }

    /// These `plugins`.
    ///
    /// # Panics
    ///
    /// When two have the same id: one would hide the other.
    pub fn of(plugins: Vec<Arc<dyn Plugin>>) -> Self {
        let mut ids = HashSet::new();
        for plugin in &plugins {
            let id = plugin.about().id.as_str();
            assert!(ids.insert(id), "two plugins have the id “{id}”");
        }
        Self {
            compiled_in: plugins.into(),
            folder: Arc::default(),
        }
    }

    /// The same, and those of `folder`.
    #[must_use]
    pub fn with_folder(self, folder: Folder) -> Self {
        Self {
            folder: Arc::new(folder),
            ..self
        }
    }

    pub fn folder(&self) -> &Arc<Folder> {
        &self.folder
    }

    /// Those that can be used now: one of the folder is there once it has described itself.
    pub fn iter(&self) -> impl Iterator<Item = &Arc<dyn Plugin>> {
        let found = self.folder.iter();
        let found = found.filter_map(|(_, found)| found.known()?.as_ref().ok());
        self.compiled_in.iter().chain(found)
    }

    /// The plugin `id`; `None` when it is not there, as that of a monitor kept from before may not be.
    pub fn get(&self, id: &str) -> Option<&Arc<dyn Plugin>> {
        self.iter().find(|plugin| plugin.about().id == id)
    }

    /// The plugin `id`, waiting for one of the folder to describe itself; or why it cannot be used, in a sentence.
    pub async fn wait_for(&self, id: &str) -> Result<&Arc<dyn Plugin>, String> {
        if let Some(found) = self.folder.get(id) {
            found.describe().await;
        }
        self.get(id).ok_or_else(|| self.missing(id))
    }

    /// Why the plugin `id` cannot be used now, in a sentence.
    pub fn missing(&self, id: &str) -> String {
        if let Some(found) = self.folder.get(id) {
            return match found.known() {
                Some(Err(why)) => format!("The plugin “{id}” cannot be used: {why}."),
                _ => format!("The plugin “{id}” has not described itself yet."),
            };
        }
        match self.folder.missing(id) {
            Some(why) => why.to_owned(),
            None => format!("The plugin “{id}” is not there."),
        }
    }

    /// What to warn of, at `now`, when what `monitor` watches expires at `expires_at`.
    pub fn warning(&self, monitor: &Monitor, expires_at: Option<i64>, now: i64) -> Option<String> {
        let about = self.get(&monitor.kind)?.about();
        let expires = about.expires.as_ref()?;
        let days = monitor.settings.as_declared(&about.settings).number(&expires.days);
        expires.warning(expires_at, days, now)
    }
}

impl Expires {
    /// What to warn of, in plain words, when it ends at `expires_at` and has fewer than `least` days left at `now`. One
    /// that has ended is always warned of; one whose end is not known never is.
    fn warning(&self, expires_at: Option<i64>, least: i64, now: i64) -> Option<String> {
        // 0 in its last day, less once it has ended.
        let days = expires_at?.saturating_sub(now).div_euclid(DAY);
        let what = &self.what;
        if days < 0 {
            return Some(format!("The {what} has expired."));
        }
        if days >= least {
            return None;
        }
        Some(match days {
            0 => format!("The {what} expires in less than a day."),
            1 => format!("The {what} expires in 1 day."),
            _ => format!("The {what} expires in {days} days."),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    #[should_panic(expected = "two plugins have the id “report”")]
    fn no_plugin_hides_another() {
        Plugins::of(vec![Arc::new(Report::default()), Arc::new(Report::default())]);
    }

    #[test]
    fn what_is_compiled_in_is_well_declared() {
        let plugins = Plugins::built_in();
        for plugin in plugins.iter() {
            let about = plugin.about();
            // Else one of the folder could take its place.
            for prefix in [folder::PROGRAM, folder::MODULE] {
                assert!(!about.id.starts_with(prefix), "{}", about.id);
            }
            let settings: BTreeSet<&str> = about.settings.iter().map(|one| one.id.as_str()).collect();
            assert_eq!(settings.len(), about.settings.len(), "{}", about.id);
            for one in &about.settings {
                let good = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_';
                assert!(!one.id.is_empty() && one.id.bytes().all(good), "{}", one.id);
                // What a new monitor starts with is good, but for what must be written first.
                assert!(one.judge(&one.starts).is_ok() || one.required, "{}", one.id);
            }
            if let Some(expires) = &about.expires {
                assert!(settings.contains(expires.days.as_str()), "{}", about.id);
            }
        }
    }

    #[test]
    fn warns_before_the_end() {
        const NOW: i64 = 1_577_836_800_000;
        let certificate = Expires {
            what: "certificate".into(),
            days: "days".into(),
        };
        let warn = |left, least| certificate.warning(Some(NOW + left), least, NOW);
        assert_eq!(certificate.warning(None, 14, NOW), None);
        assert_eq!(warn(14 * DAY, 14), None);
        assert_eq!(
            warn(14 * DAY - 1, 14).as_deref(),
            Some("The certificate expires in 13 days.")
        );
        assert_eq!(warn(DAY, 14).as_deref(), Some("The certificate expires in 1 day."));
        assert_eq!(
            warn(DAY - 1, 14).as_deref(),
            Some("The certificate expires in less than a day.")
        );
        assert_eq!(warn(-1, 14).as_deref(), Some("The certificate has expired."));
        // Warnings before the end are off.
        assert_eq!(warn(DAY - 1, 0), None);
        assert_eq!(warn(-1, 0).as_deref(), Some("The certificate has expired."));
    }
}
