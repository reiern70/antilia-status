//! Monitors that cannot be checked: their plugin is gone, its settings no longer fit, or it broke.
//!
//! That is no failure of the service, so no incident opens and the public page tells nothing of it. But silence would read
//! as "all is well", so the administrator is told once it has lasted for as many checks in a row as open an incident, and
//! again when the monitor is checked. It is not counted during a planned maintenance, as failures are not.

use sqlx::SqliteConnection;

use crate::alerts::queue;
use crate::incidents::IncidentEvent;
use crate::monitor::Monitor;

/// A time in which a monitor could not be checked, and that the administrator was told of.
#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct Blind {
    pub id: i64,
    pub monitor_id: i64,
    /// For the administrator alone.
    pub reason: String,
    pub began_at: i64,
    /// `None` while it lasts.
    pub ended_at: Option<i64>,
}

/// Has it told that `monitor` cannot be checked, for `reason`, once that was so `in_row` times. `Store::cannot_check`
/// calls it within its transaction. As with incidents, the database alone says whether it was told.
pub async fn follow(
    write: &mut SqliteConnection,
    monitor: &Monitor,
    reason: &str,
    in_row: u32,
    at: i64,
) -> Result<Option<IncidentEvent>, sqlx::Error> {
    if in_row < monitor.failures_to_open.max(1) {
        return Ok(None);
    }
    let begun: Option<i64> = sqlx::query_scalar(
        "INSERT INTO blind (monitor_id, reason, began_at) VALUES (?, ?, ?)
         ON CONFLICT (monitor_id) WHERE ended_at IS NULL DO NOTHING
         RETURNING id",
    )
    .bind(monitor.id)
    .bind(reason)
    .bind(at)
    .fetch_optional(&mut *write)
    .await?;
    tell(write, begun, IncidentEvent::Opened).await
}

/// Has it told that the monitor `monitor_id` is checked again, at `at`, if it was told that it could not be. What records
/// a result, good or bad, calls it within its transaction.
pub async fn checked(
    write: &mut SqliteConnection,
    monitor_id: i64,
    at: i64,
) -> Result<Option<IncidentEvent>, sqlx::Error> {
    let ended = end(write, monitor_id, at).await?;
    tell(write, ended, IncidentEvent::Closed).await
}

/// Ends it without telling, as the monitor `monitor_id` is paused at `at`; nor is it told that it began, if that waits.
pub async fn monitor_paused(write: &mut SqliteConnection, monitor_id: i64, at: i64) -> Result<(), sqlx::Error> {
    if let Some(blind) = end(write, monitor_id, at).await? {
        queue::give_up_blind(write, blind, "The monitor was paused.").await?;
    }
    Ok(())
}

async fn tell(
    write: &mut SqliteConnection,
    blind: Option<i64>,
    event: IncidentEvent,
) -> Result<Option<IncidentEvent>, sqlx::Error> {
    let Some(blind) = blind else {
        return Ok(None);
    };
    queue::add_blind(write, blind, event).await?;
    Ok(Some(event))
}

async fn end(write: &mut SqliteConnection, monitor_id: i64, at: i64) -> Result<Option<i64>, sqlx::Error> {
    // The clock may have been set back since it began.
    sqlx::query_scalar(
        "UPDATE blind SET ended_at = max(began_at, ?) WHERE monitor_id = ? AND ended_at IS NULL RETURNING id",
    )
    .bind(at)
    .bind(monitor_id)
    .fetch_optional(write)
    .await
}
