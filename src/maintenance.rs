//! Planned maintenance: periods, once or repeated, in which failures open no incident and send no alert. Issue #17.

use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

/// How often a maintenance comes back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(rename_all = "lowercase")]
pub enum Repeats {
    #[default]
    Never,
    Daily,
    Weekly,
    Monthly,
}

/// A planned maintenance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct Maintenance {
    pub id: i64,
    pub title: String,
    /// The first period, or the only one.
    pub starts_at: i64,
    pub ends_at: i64,
    pub repeats: Repeats,
    /// The IANA time zone whose clock the repeated periods follow.
    pub zone: String,
}

/// Whether the monitor `monitor_id` is in maintenance at `at`. `Store::record` asks it within its transaction.
pub async fn is_on(_read: &mut SqliteConnection, _monitor_id: i64, _at: i64) -> Result<bool, sqlx::Error> {
    Ok(false)
}

/// Stands in for the type of issue #17.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicMaintenance {
    pub title: String,
    pub starts_at: i64,
    pub ends_at: i64,
    pub zone: String,
    pub monitors: Vec<String>,
}

/// Stands in for the type of issue #17.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Period;

impl PublicMaintenance {
    pub fn period(&self) -> Period {
        Period
    }
}

impl Period {
    pub fn shown(self, _zone: &str) -> String {
        String::new()
    }
}
