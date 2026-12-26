//! What a plugin is: the one thing that knows a kind of monitor. `docs/plugins-design.md` says why it is so.
//!
//! The core knows no kind. It keeps the schedule, the time limit, the incidents, the alerts, the history and the policy
//! of private addresses, and asks the [`Plugin`] of a monitor for the rest.

pub mod settings;

use bails::BoxFuture;

use crate::checks::CheckResult;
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

/// Something that ends at a time the checks tell, and is warned of before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expires {
    /// What it is, within a sentence: `certificate`.
    pub what: String,
    /// The number setting with the days before its end from which it is warned of.
    pub days: String,
}

/// What a check is made with.
#[derive(Clone, Copy, Debug)]
pub struct Asked<'a> {
    /// As the plugin declares them now, and each within its limits.
    pub settings: &'a Settings,
    /// When the check began.
    pub checked_at: i64,
    pub timeout_s: u32,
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
