//! Incidents: a time in which a service did not answer, or that an administrator tells of. Issue #11.

use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

use crate::checks::CheckResult;
use crate::monitor::Monitor;

/// An incident.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct Incident {
    pub id: i64,
    /// `None` for one opened by hand that is of no one monitor.
    pub monitor_id: Option<i64>,
    /// What the public page calls it.
    pub title: String,
    /// Why the checks failed, for the administrator alone.
    pub reason: Option<String>,
    pub by_hand: bool,
    /// Whether the public page shows it.
    pub public: bool,
    pub opened_at: i64,
    pub closed_at: Option<i64>,
}

/// What an administrator wrote of an incident, for the users.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct IncidentNote {
    pub id: i64,
    pub incident_id: i64,
    pub written_at: i64,
    pub text: String,
}

/// What happened to an incident, which an alert tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(rename_all = "lowercase")]
pub enum IncidentEvent {
    Opened,
    Closed,
}

/// Opens or closes the incident of `monitor` after `result`, the `failures_in_row`th failure in a row or none, and
/// writes the alerts to send. `Store::record` calls it within its transaction, and not for a result of a maintenance.
pub async fn follow(
    _write: &mut SqliteConnection,
    _monitor: &Monitor,
    _result: &CheckResult,
    _failures_in_row: u32,
) -> Result<Option<IncidentEvent>, sqlx::Error> {
    Ok(None)
}
