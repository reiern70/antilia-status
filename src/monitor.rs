//! What the program knows of a monitor of any kind. What is of one kind is in its settings, which its plugin reads.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::plugins::About;
use crate::plugins::settings::Settings;

/// A monitor, as an administrator set it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct Monitor {
    /// The key the database gave it, `0` for one not saved yet.
    pub id: i64,
    /// Which version of the settings this is.
    pub revision: i64,
    pub name: String,
    /// The id of its plugin.
    pub kind: String,
    /// What the plugin shows for its settings, without a secret.
    pub address: String,
    /// What the plugin declares.
    #[sqlx(try_from = "String")]
    pub settings: Settings,
    /// How often it is checked, or how often the job reports.
    pub interval_s: u32,
    /// The time limit of a check, or how late the job may report.
    pub timeout_s: u32,
    pub paused: bool,
    /// How many checks in a row fail before an incident opens.
    pub failures_to_open: u32,
    /// The secret in the address where its results are reported; `None` when it is asked for them.
    pub report_key: Option<String>,
    /// Whether the public page shows it.
    pub public: bool,
    /// The name the public page gives it, or nothing for its own.
    pub public_name: String,
    /// The group of the public page it is in, or nothing.
    pub public_group: String,
}

impl Monitor {
    /// What a new monitor of the plugin that says `about` starts from. One whose results come in still needs its
    /// `report_key`.
    pub fn new(about: &About) -> Self {
        Self {
            id: 0,
            revision: 0,
            name: String::new(),
            kind: about.id.clone(),
            address: String::new(),
            settings: Settings::starting(&about.settings),
            interval_s: about.starts.interval_s,
            timeout_s: about.starts.timeout_s,
            paused: false,
            failures_to_open: about.starts.failures_to_open,
            report_key: None,
            public: false,
            public_name: String::new(),
            public_group: String::new(),
        }
    }

    /// Whether its results are reported at its secret address, and none is asked for.
    pub fn is_reported(&self) -> bool {
        self.report_key.is_some()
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
