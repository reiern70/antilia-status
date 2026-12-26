//! When the jobs that report did, and until when they may. Issue #18.
//!
//! Each reads the clock once it holds the database, so the times are in the order of the writes, and a report that comes
//! just when it would be late is either in time or newer than the failure.

use crate::monitor::Monitor;
use crate::now;
use crate::store::Store;

/// Reports of a job closer than this are one, so that who calls without end does not fill the database.
const SAME_REPORT: i64 = 5_000;

/// A report that did not come in time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Late {
    /// When it was found to be late.
    pub at: i64,
    /// The last report, if there was any.
    pub reported_at: Option<i64>,
}

fn interval(monitor: &Monitor) -> i64 {
    i64::from(monitor.interval_s) * 1000
}

/// How long after a report the next one is late.
fn allowed(monitor: &Monitor) -> i64 {
    interval(monitor) + i64::from(monitor.timeout_s) * 1000
}

impl Store {
    /// The monitor whose job calls the address with `key`.
    pub async fn monitor_of_report_key(&self, key: &str) -> Result<Option<Monitor>, sqlx::Error> {
        sqlx::query_as("SELECT * FROM monitor WHERE report_key = ? AND kind = 'report'")
            .bind(key)
            .fetch_optional(self.pool())
            .await
    }

    /// Keeps that the job of `monitor` reported now, and gives the time, or `None` when there is no result to record: the
    /// monitor is paused, or this repeats a report of a moment ago.
    pub async fn job_reported(&self, monitor: &Monitor) -> Result<Option<i64>, sqlx::Error> {
        let mut write = self.write().await?;
        let now = now();
        let kept = sqlx::query(
            "UPDATE monitor_state SET reported_at = ?1, next_check_at = ?2
             WHERE monitor_id = ?3 AND NOT (up IS 1 AND reported_at IS NOT NULL AND reported_at BETWEEN ?4 AND ?1)",
        )
        .bind(now)
        .bind(now + allowed(monitor))
        .bind(monitor.id)
        .bind(now - SAME_REPORT)
        .execute(&mut *write)
        .await?
        .rows_affected();
        write.commit().await?;
        Ok((kept > 0 && !monitor.paused).then_some(now))
    }

    /// Whether the report of `monitor`, as its settings were read, is late now, and sets when it is due next: after a
    /// whole interval for one that starts, and again after each interval without a report.
    pub async fn report_late(&self, monitor: &Monitor) -> Result<Option<Late>, sqlx::Error> {
        let mut write = self.write().await?;
        let now = now();
        let state: Option<(i64, Option<i64>)> = sqlx::query_as(
            "SELECT next_check_at, reported_at FROM monitor_state JOIN monitor ON monitor.id = monitor_id
             WHERE monitor_id = ? AND revision = ? AND kind = 'report' AND NOT paused",
        )
        .bind(monitor.id)
        .bind(monitor.revision)
        .fetch_optional(&mut *write)
        .await?;
        let Some((due_at, reported_at)) = state else {
            return Ok(None);
        };
        // Further away than it is ever set, when the clock was put back.
        let starts = due_at == 0 || due_at > now + allowed(monitor);
        if !starts && due_at > now {
            return Ok(None);
        }
        let next = now + if starts { allowed(monitor) } else { interval(monitor) };
        sqlx::query("UPDATE monitor_state SET next_check_at = ? WHERE monitor_id = ?")
            .bind(next)
            .bind(monitor.id)
            .execute(&mut *write)
            .await?;
        write.commit().await?;
        Ok((!starts).then_some(Late { at: now, reported_at }))
    }
}
