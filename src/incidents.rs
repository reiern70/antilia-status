//! Incidents: a time in which a service did not answer, or that an administrator tells of. Issue #11.

use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

use crate::alerts::queue;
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
/// writes the alerts to send. `Store::record` calls it within its transaction, and not for a failure of a maintenance.
///
/// The database alone says whether an incident is open, so a restart changes nothing. One opened by hand is left as it
/// is: the checks neither close it nor take it for theirs.
pub async fn follow(
    write: &mut SqliteConnection,
    monitor: &Monitor,
    result: &CheckResult,
    failures_in_row: u32,
) -> Result<Option<IncidentEvent>, sqlx::Error> {
    let (incident, event) = if result.up {
        (
            close(write, monitor.id, result.checked_at).await?,
            IncidentEvent::Closed,
        )
    } else if failures_in_row >= monitor.failures_to_open.max(1) {
        (open(write, monitor, result).await?, IncidentEvent::Opened)
    } else {
        return Ok(None);
    };
    let Some(incident) = incident else {
        return Ok(None);
    };
    queue::add(write, incident, event).await?;
    Ok(Some(event))
}

/// Ends what the checks of the monitor `monitor_id` began, since it is paused at `at`: its incident closes without an
/// alert, as nobody knows whether the service answers, and its failures are counted from none when it goes on. That it
/// opened is told to nobody who was not told yet, as nothing would follow. What pauses a monitor calls it within its
/// transaction. A monitor whose settings change otherwise keeps its incident, until a check goes well.
pub async fn monitor_paused(write: &mut SqliteConnection, monitor_id: i64, at: i64) -> Result<(), sqlx::Error> {
    if let Some(incident) = close(write, monitor_id, at).await? {
        queue::give_up(write, incident, "The monitor was paused.").await?;
    }
    sqlx::query("UPDATE monitor_state SET failures_in_row = 0 WHERE monitor_id = ?")
        .bind(monitor_id)
        .execute(write)
        .await?;
    Ok(())
}

/// Shows the incident the checks have open of a monitor that is now on the public page, as `after` says and `before` did
/// not, which shows it as down. Its title gets the name for that page, unless an administrator wrote another. What
/// saves a monitor calls it within its transaction.
pub async fn monitor_published(
    write: &mut SqliteConnection,
    before: &Monitor,
    after: &Monitor,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE incident SET public = 1, title = CASE title WHEN ? THEN ? ELSE title END
         WHERE monitor_id = ? AND closed_at IS NULL AND NOT by_hand",
    )
    .bind(title(before))
    .bind(title(after))
    .bind(after.id)
    .execute(write)
    .await?;
    Ok(())
}

/// Opens an incident of `monitor` and gives its id, or `None` when the checks have one open.
async fn open(
    write: &mut SqliteConnection,
    monitor: &Monitor,
    result: &CheckResult,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO incident (monitor_id, title, reason, by_hand, public, opened_at)
         VALUES (?, ?, ?, 0, ?, ?)
         ON CONFLICT (monitor_id) WHERE closed_at IS NULL AND NOT by_hand DO NOTHING
         RETURNING id",
    )
    .bind(monitor.id)
    .bind(title(monitor))
    .bind(&result.reason)
    .bind(monitor.public)
    .bind(result.checked_at)
    .fetch_optional(write)
    .await
}

/// Closes the incident the checks of the monitor opened and gives its id, or `None` when there is none.
async fn close(write: &mut SqliteConnection, monitor_id: i64, at: i64) -> Result<Option<i64>, sqlx::Error> {
    // The clock may have been set back since it opened.
    sqlx::query_scalar(
        "UPDATE incident SET closed_at = max(opened_at, ?)
         WHERE monitor_id = ? AND closed_at IS NULL AND NOT by_hand
         RETURNING id",
    )
    .bind(at)
    .bind(monitor_id)
    .fetch_optional(write)
    .await
}

/// What the public page calls an incident of `monitor`: never its address, nor the reason.
fn title(monitor: &Monitor) -> String {
    let public_name = monitor.public_name.trim();
    let name = if public_name.is_empty() {
        &monitor.name
    } else {
        public_name
    };
    format!("{name} is down")
}
