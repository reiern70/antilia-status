//! The results of the checks and their summaries. Issue #6.
//!
//! Each result is kept for a week, the summary of its hour for ninety days and that of its day for two years, unless
//! [`Keep`] says otherwise. The summaries grow with each result, so reading a long period never reads the results.
//!
//! The 95th percentile cannot grow so. An hour's is calculated again with each result, from the results of that hour;
//! a day's, from those of the day, when the monitor's next hour begins. So today's is up to an hour behind, and a day
//! in which the checks stopped lacks its last hour until they go on.

use std::collections::BTreeMap;
use std::time::Duration;

use sqlx::{FromRow, SqliteConnection};

use crate::chart::Point;
use crate::checks::CheckResult;
use crate::figures::{DAY, HOUR, Summary, p95};
use crate::incidents::{self, IncidentEvent};
use crate::monitor::Monitor;
use crate::store::Store;
use crate::{blind, maintenance, now};

/// The longest reason kept, in characters: part of it may come from the service.
const LONGEST_REASON: usize = 500;

/// How many results one transaction removes, so that the checks wait only a moment to be recorded.
const REMOVED_AT_ONCE: i64 = 1000;

/// What recording a result did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recorded {
    /// Nothing was kept: the monitor was changed, paused or deleted while it was checked, or has a newer result, as
    /// when a job reports while the scheduler records it as late.
    Stale,
    /// It was kept, and what began or ended with it, if anything: an incident, or that the monitor cannot be checked.
    /// There may be alerts to send then.
    Kept(Option<IncidentEvent>),
}

/// What a summary adds up, in UTC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::Type)]
#[sqlx(rename_all = "lowercase")]
pub enum Span {
    Hour,
    Day,
}

impl Span {
    /// How long it is, in milliseconds.
    pub fn millis(self) -> i64 {
        match self {
            Self::Hour => HOUR,
            Self::Day => DAY,
        }
    }

    /// The start of the hour or the day that `at` is in.
    pub fn start_of(self, at: i64) -> i64 {
        at - at.rem_euclid(self.millis())
    }
}

/// A result as it was kept, for the administrator alone.
#[derive(Clone, Debug, PartialEq, Eq, FromRow)]
pub struct StoredResult {
    pub id: i64,
    pub checked_at: i64,
    pub up: bool,
    pub millis: Option<u32>,
    pub status: Option<u16>,
    pub reason: Option<String>,
    /// Whether it was made during planned maintenance.
    pub maintenance: bool,
}

/// Which results to read: those of `monitor` in `from..to`, or its failures alone.
#[derive(Clone, Copy, Debug)]
pub struct Wanted {
    pub monitor: i64,
    pub from: i64,
    pub to: i64,
    pub failures_only: bool,
}

/// The order of a list of results.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResultOrder {
    #[default]
    NewestFirst,
    OldestFirst,
    /// Those without a response time last, as in the next one.
    SlowestFirst,
    FastestFirst,
}

impl ResultOrder {
    fn sql(self) -> &'static str {
        match self {
            Self::NewestFirst => "checked_at DESC, id DESC",
            Self::OldestFirst => "checked_at, id",
            Self::SlowestFirst => "millis IS NULL, millis DESC, checked_at DESC, id DESC",
            Self::FastestFirst => "millis IS NULL, millis, checked_at DESC, id DESC",
        }
    }
}

/// What the program knows of a monitor now: its last result, whose fields are `None` before the first, and what is due.
#[derive(Clone, Debug, PartialEq, Eq, FromRow)]
pub struct MonitorState {
    pub monitor_id: i64,
    pub next_check_at: i64,
    pub failures_in_row: u32,
    pub checked_at: Option<i64>,
    pub up: Option<bool>,
    pub millis: Option<u32>,
    /// Why the last check failed, for the administrator alone.
    pub reason: Option<String>,
    /// When what the checks last saw ends, as a certificate.
    pub expires_at: Option<i64>,
    /// When the job last reported.
    pub reported_at: Option<i64>,
    /// Why the last check could not be made, for the administrator alone. The last result is of before.
    pub cannot_check: Option<String>,
    /// How many checks in a row could not be made.
    pub cannot_check_in_row: u32,
}

/// For how many days the history is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keep {
    /// Each result. A day's 95th percentile needs its results until the day is over, so never fewer than two.
    pub results: u32,
    pub hours: u32,
    pub days: u32,
}

impl Default for Keep {
    fn default() -> Self {
        Self {
            results: 7,
            hours: 90,
            days: 731,
        }
    }
}

/// A row that says which monitor it is of.
#[derive(FromRow)]
struct Of<T> {
    monitor_id: i64,
    #[sqlx(flatten)]
    row: T,
}

impl Store {
    /// Keeps what a check of `monitor` found, in one transaction: the result, the summaries of its hour and day, and
    /// the monitor's state, unless the monitor's revision is another by now. `incidents::follow` opens or closes the
    /// incident, which writes the alerts.
    ///
    /// A failure during maintenance, which `maintenance::end_of` tells, opens no incident and leaves the count of
    /// failures in a row as it was. A good result closes one then too.
    ///
    /// `next_check_at` and `reported_at` of the state stay as they are: see [`record_and_plan`](Self::record_and_plan).
    pub async fn record(&self, monitor: &Monitor, result: &CheckResult) -> Result<Recorded, sqlx::Error> {
        self.keep(monitor, result, None).await
    }

    /// As [`record`](Self::record), and in the same transaction plans the next check of `monitor` at `next`. After a
    /// failure during maintenance it comes no later than the end of that maintenance: else a monitor that is looked at
    /// once a day, always during a daily maintenance, would never open an incident.
    pub async fn record_and_plan(
        &self,
        monitor: &Monitor,
        result: &CheckResult,
        next: i64,
    ) -> Result<Recorded, sqlx::Error> {
        self.keep(monitor, result, Some(next)).await
    }

    async fn keep(&self, monitor: &Monitor, result: &CheckResult, next: Option<i64>) -> Result<Recorded, sqlx::Error> {
        let mut result = result.clone();
        if let Some(reason) = &mut result.reason {
            shorten(reason);
        }
        let result = &result;

        let mut write = self.write().await?;
        // A time later than now is of a clock that was wrong since: it does not make this result an old one. A job that
        // reported since it was found late is not late, though its report is still to be recorded.
        let failures_before: Option<u32> = sqlx::query_scalar(
            "SELECT failures_in_row FROM monitor JOIN monitor_state ON monitor_id = id
             WHERE id = ?1 AND revision = ?2 AND NOT paused
                 AND (checked_at IS NULL OR checked_at <= ?3 OR checked_at > ?4)
                 AND (?5 OR reported_at IS NULL OR reported_at < ?3 OR reported_at > ?4)",
        )
        .bind(monitor.id)
        .bind(monitor.revision)
        .bind(result.checked_at)
        .bind(now())
        .bind(result.up)
        .fetch_optional(&mut *write)
        .await?;
        let Some(failures_before) = failures_before else {
            return Ok(Recorded::Stale);
        };
        let maintenance_ends = maintenance::end_of(&mut write, monitor.id, result.checked_at).await?;
        let in_maintenance = maintenance_ends.is_some();
        let next = match maintenance_ends {
            Some(end) if !result.up => next.map(|next| next.min(end)),
            _ => next,
        };
        let failures_in_row = match (result.up, in_maintenance) {
            (true, _) => 0,
            (false, true) => failures_before,
            (false, false) => failures_before.saturating_add(1),
        };

        sqlx::query(
            "INSERT INTO check_result (monitor_id, checked_at, up, millis, status, reason, maintenance)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(monitor.id)
        .bind(result.checked_at)
        .bind(result.up)
        .bind(result.millis)
        .bind(result.status)
        .bind(&result.reason)
        .bind(in_maintenance)
        .execute(&mut *write)
        .await?;
        summarize(&mut write, monitor.id, result, in_maintenance).await?;
        // A check that saw no certificate, as of a site that is down, leaves the last one seen.
        sqlx::query(
            "UPDATE monitor_state SET failures_in_row = ?1, checked_at = ?2, up = ?3, millis = ?4, reason = ?5,
                 expires_at = coalesce(?6, expires_at), next_check_at = coalesce(?7, next_check_at),
                 cannot_check = NULL, cannot_check_in_row = 0
             WHERE monitor_id = ?8",
        )
        .bind(failures_in_row)
        .bind(result.checked_at)
        .bind(result.up)
        .bind(result.millis)
        .bind(&result.reason)
        .bind(result.expires_at)
        .bind(next)
        .bind(monitor.id)
        .execute(&mut *write)
        .await?;

        let event = if in_maintenance && !result.up {
            None
        } else {
            incidents::follow(&mut write, monitor, result, failures_in_row).await?
        };
        let seen = blind::checked(&mut write, monitor.id, result.checked_at).await?;
        write.commit().await?;
        Ok(Recorded::Kept(event.or(seen)))
    }

    /// Keeps that a check of `monitor` could not be made, for `reason`, and plans the next one at `next`. It is no
    /// result: the last one, the failures in a row and an incident stay as they are. `blind::follow` writes the alerts
    /// once it was so often enough in a row, which a planned maintenance does not count; after one it is tried again at
    /// once.
    pub async fn cannot_check(&self, monitor: &Monitor, reason: &str, next: i64) -> Result<Recorded, sqlx::Error> {
        let mut reason = reason.to_owned();
        shorten(&mut reason);
        let mut write = self.write().await?;
        let now = now();
        let maintenance_ends = maintenance::end_of(&mut write, monitor.id, now).await?;
        let in_row: Option<u32> = sqlx::query_scalar(
            "UPDATE monitor_state SET cannot_check = ?1, cannot_check_in_row = cannot_check_in_row + ?2,
                 next_check_at = ?3
             WHERE monitor_id = (SELECT id FROM monitor WHERE id = ?4 AND revision = ?5 AND NOT paused)
             RETURNING cannot_check_in_row",
        )
        .bind(&reason)
        .bind(maintenance_ends.is_none())
        .bind(maintenance_ends.map_or(next, |end| next.min(end)))
        .bind(monitor.id)
        .bind(monitor.revision)
        .fetch_optional(&mut *write)
        .await?;
        let Some(in_row) = in_row else {
            return Ok(Recorded::Stale);
        };
        let event = if maintenance_ends.is_some() {
            None
        } else {
            blind::follow(&mut write, monitor, &reason, in_row, now).await?
        };
        write.commit().await?;
        Ok(Recorded::Kept(event))
    }

    /// What is known of `monitor` now, unless it was deleted.
    pub async fn state(&self, monitor: i64) -> Result<Option<MonitorState>, sqlx::Error> {
        sqlx::query_as("SELECT * FROM monitor_state WHERE monitor_id = ?")
            .bind(monitor)
            .fetch_optional(self.pool())
            .await
    }

    /// The summaries of `monitor` that start in `from..to`, the oldest first, that of the running hour or day too. An
    /// hour or a day without checks has none.
    pub async fn summaries(&self, monitor: i64, span: Span, from: i64, to: i64) -> Result<Vec<Summary>, sqlx::Error> {
        let mut found = self.summaries_of(&[monitor], span, from, to).await?;
        Ok(found.remove(&monitor).unwrap_or_default())
    }

    /// The summaries of `monitors` that start in `from..to`, the oldest first. A monitor without one is left out,
    /// and so is an hour or a day without checks. Give `from` as [`Span::start_of`] to have its whole hour or day.
    pub async fn summaries_of(
        &self,
        monitors: &[i64],
        span: Span,
        from: i64,
        to: i64,
    ) -> Result<BTreeMap<i64, Vec<Summary>>, sqlx::Error> {
        let rows = sqlx::query_as(SUMMARIES)
            .bind(ids(monitors))
            .bind(span)
            .bind(from)
            .bind(to)
            .fetch_all(self.pool())
            .await?;
        Ok(by_monitor(rows))
    }

    /// The last `limit` checks of each of `monitors`, the oldest first, for a chart in a list.
    pub async fn last_points(&self, monitors: &[i64], limit: u32) -> Result<BTreeMap<i64, Vec<Point>>, sqlx::Error> {
        let rows = sqlx::query_as(LAST_POINTS)
            .bind(ids(monitors))
            .bind(limit)
            .fetch_all(self.pool())
            .await?;
        Ok(by_monitor(rows))
    }

    /// The checks of `monitor` in `from..to`, the oldest first.
    pub async fn points(&self, monitor: i64, from: i64, to: i64) -> Result<Vec<Point>, sqlx::Error> {
        sqlx::query_as(POINTS)
            .bind(monitor)
            .bind(from)
            .bind(to)
            .fetch_all(self.pool())
            .await
    }

    /// The results `wanted` names in `order`, at most `limit` of them after the first `skip`.
    pub async fn results(
        &self,
        wanted: Wanted,
        order: ResultOrder,
        limit: u64,
        skip: u64,
    ) -> Result<Vec<StoredResult>, sqlx::Error> {
        let order = order.sql();
        let sql = format!(
            "SELECT id, checked_at, up, millis, status, reason, maintenance {WANTED} ORDER BY {order} LIMIT ? OFFSET ?"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(wanted.monitor)
            .bind(wanted.from)
            .bind(wanted.to)
            .bind(wanted.failures_only)
            .bind(i64::try_from(limit).unwrap_or(i64::MAX))
            .bind(i64::try_from(skip).unwrap_or(i64::MAX))
            .fetch_all(self.pool())
            .await
    }

    /// The result `id`.
    pub async fn result(&self, id: i64) -> Result<Option<StoredResult>, sqlx::Error> {
        sqlx::query_as("SELECT id, checked_at, up, millis, status, reason, maintenance FROM check_result WHERE id = ?")
            .bind(id)
            .fetch_optional(self.pool())
            .await
    }

    /// How many results `wanted` names.
    pub async fn count_results(&self, wanted: Wanted) -> Result<u64, sqlx::Error> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) {WANTED}")))
            .bind(wanted.monitor)
            .bind(wanted.from)
            .bind(wanted.to)
            .bind(wanted.failures_only)
            .fetch_one(self.pool())
            .await
    }

    /// Removes the results and the summaries that `keep` keeps no longer at `at`, a few at a time. Gives how many
    /// results it removed.
    pub async fn remove_old(&self, keep: Keep, at: i64) -> Result<u64, sqlx::Error> {
        let before = |days: u32| at.saturating_sub(i64::from(days) * DAY);
        let mut removed = 0;
        loop {
            let now_removed = sqlx::query(REMOVE_RESULTS)
                .bind(before(keep.results.max(2)))
                .bind(REMOVED_AT_ONCE)
                .execute(self.pool())
                .await?
                .rows_affected();
            removed += now_removed;
            if now_removed < REMOVED_AT_ONCE as u64 {
                break;
            }
            // The checks that wait to be recorded go first.
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for (span, days) in [(Span::Hour, keep.hours), (Span::Day, keep.days)] {
            sqlx::query(REMOVE_SUMMARIES)
                .bind(span)
                .bind(before(days))
                .execute(self.pool())
                .await?;
        }
        Ok(removed)
    }
}

/// Cuts `reason` at the most characters that are kept.
fn shorten(reason: &mut String) {
    if let Some((end, _)) = reason.char_indices().nth(LONGEST_REASON) {
        reason.truncate(end);
    }
}

/// Removes what is too old, at once and then each hour, without end.
pub async fn remove_old_history(store: Store, keep: Keep) {
    let mut hourly = tokio::time::interval(Duration::from_secs(60 * 60));
    hourly.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        hourly.tick().await;
        match store.remove_old(keep, now()).await {
            Ok(0) => {}
            Ok(removed) => tracing::debug!("removed {removed} old results"),
            Err(error) => tracing::warn!("the old results could not be removed: {error}"),
        }
    }
}

// CROSS JOIN keeps the order written: each monitor, then its rows by the key.
const SUMMARIES: &str = "SELECT s.* FROM json_each(?1) AS m CROSS JOIN summary AS s
     WHERE s.monitor_id = m.value AND s.span = ?2 AND s.start_at >= ?3 AND s.start_at < ?4
     ORDER BY s.monitor_id, s.start_at";

const LAST_POINTS: &str = "SELECT r.monitor_id, r.checked_at, r.up, r.millis
     FROM json_each(?1) AS m CROSS JOIN check_result AS r
     WHERE r.id IN (SELECT id FROM check_result WHERE monitor_id = m.value ORDER BY checked_at DESC LIMIT ?2)
     ORDER BY r.monitor_id, r.checked_at";

const WANTED: &str = "FROM check_result
     WHERE monitor_id = ? AND checked_at >= ? AND checked_at < ? AND NOT (? AND up)";

const POINTS: &str = "SELECT checked_at, up, millis FROM check_result
     WHERE monitor_id = ? AND checked_at >= ? AND checked_at < ? ORDER BY checked_at";

/// The response times a percentile is of.
const TIMES: &str = "SELECT millis FROM check_result
     WHERE monitor_id = ? AND checked_at >= ? AND checked_at < ? AND up AND millis IS NOT NULL AND NOT maintenance";

const REMOVE_RESULTS: &str = "DELETE FROM check_result WHERE id IN
     (SELECT id FROM check_result WHERE checked_at < ? ORDER BY checked_at LIMIT ?)";

// By monitor, because the key begins with it.
const REMOVE_SUMMARIES: &str = "DELETE FROM summary
     WHERE monitor_id IN (SELECT id FROM monitor) AND span = ? AND start_at < ?";

/// The monitors as one parameter, a JSON array, however many they are.
fn ids(monitors: &[i64]) -> String {
    serde_json::json!(monitors).to_string()
}

fn by_monitor<T>(rows: Vec<Of<T>>) -> BTreeMap<i64, Vec<T>> {
    let mut found = BTreeMap::<i64, Vec<T>>::new();
    for Of { monitor_id, row } in rows {
        found.entry(monitor_id).or_default().push(row);
    }
    found
}

/// Adds a result, already kept, to the summaries of its hour and its day.
async fn summarize(
    write: &mut SqliteConnection,
    monitor: i64,
    result: &CheckResult,
    in_maintenance: bool,
) -> Result<(), sqlx::Error> {
    let hour = Span::Hour.start_of(result.checked_at);
    let checks_of_hour = add(write, monitor, Span::Hour, result, in_maintenance).await?;
    add(write, monitor, Span::Day, result, in_maintenance).await?;
    find_p95(write, monitor, Span::Hour, hour).await?;
    if checks_of_hour == 1 {
        let hour_before: Option<i64> = sqlx::query_scalar(
            "SELECT start_at FROM summary WHERE monitor_id = ? AND span = 'hour' AND start_at < ?
             ORDER BY start_at DESC LIMIT 1",
        )
        .bind(monitor)
        .bind(hour)
        .fetch_optional(&mut *write)
        .await?;
        if let Some(hour_before) = hour_before {
            find_p95(write, monitor, Span::Day, Span::Day.start_of(hour_before)).await?;
        }
    }
    Ok(())
}

/// Adds a result to one summary; gives how many checks it has now.
async fn add(
    write: &mut SqliteConnection,
    monitor: i64,
    span: Span,
    result: &CheckResult,
    in_maintenance: bool,
) -> Result<i64, sqlx::Error> {
    let millis = result.millis.filter(|_| result.up && !in_maintenance);
    sqlx::query_scalar(
        "INSERT INTO summary (monitor_id, span, start_at, checks, failures, maintenance, timed, millis_sum, millis_p95)
         VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6 IS NOT NULL, coalesce(?6, 0), ?6)
         ON CONFLICT (monitor_id, span, start_at) DO UPDATE SET
             checks = checks + 1,
             failures = failures + excluded.failures,
             maintenance = maintenance + excluded.maintenance,
             timed = timed + excluded.timed,
             millis_sum = millis_sum + excluded.millis_sum,
             millis_p95 = coalesce(millis_p95, excluded.millis_p95)
         RETURNING checks",
    )
    .bind(monitor)
    .bind(span)
    .bind(span.start_of(result.checked_at))
    .bind(!result.up && !in_maintenance)
    .bind(in_maintenance)
    .bind(millis)
    .fetch_one(write)
    .await
}

/// Calculates the 95th percentile of a summary from its results, if they are all still there.
async fn find_p95(write: &mut SqliteConnection, monitor: i64, span: Span, start: i64) -> Result<(), sqlx::Error> {
    let mut times: Vec<u32> = sqlx::query_scalar(TIMES)
        .bind(monitor)
        .bind(start)
        .bind(start + span.millis())
        .fetch_all(&mut *write)
        .await?;
    let Some(p95) = p95(&mut times) else {
        return Ok(());
    };
    sqlx::query("UPDATE summary SET millis_p95 = ? WHERE monitor_id = ? AND span = ? AND start_at = ? AND timed = ?")
        .bind(p95)
        .bind(monitor)
        .bind(span)
        .bind(start)
        .bind(times.len() as i64)
        .execute(write)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_hour_and_a_day_start_in_utc() {
        assert_eq!(Span::Hour.start_of(DAY + HOUR + 1), DAY + HOUR);
        assert_eq!(Span::Day.start_of(DAY + HOUR), DAY);
        assert_eq!(Span::Day.start_of(-1), -DAY);
    }

    /// No query of the history reads a table from end to end, however large it is.
    #[tokio::test]
    async fn every_query_goes_by_an_index() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(&folder.path().join("antilia.db")).await.unwrap();
        let wanted = format!("SELECT * {WANTED} ORDER BY {}", ResultOrder::default().sql());
        for (sql, index) in [
            (
                SUMMARIES,
                "PRIMARY KEY (monitor_id=? AND span=? AND start_at>? AND start_at<?)",
            ),
            (LAST_POINTS, "check_result_of_monitor (monitor_id=?)"),
            (
                wanted.as_str(),
                "check_result_of_monitor (monitor_id=? AND checked_at>? AND checked_at<?)",
            ),
            (
                POINTS,
                "check_result_of_monitor (monitor_id=? AND checked_at>? AND checked_at<?)",
            ),
            (
                TIMES,
                "check_result_of_monitor (monitor_id=? AND checked_at>? AND checked_at<?)",
            ),
            (REMOVE_RESULTS, "check_result_by_age (checked_at<?)"),
            (REMOVE_SUMMARIES, "PRIMARY KEY (monitor_id=? AND span=? AND start_at<?)"),
        ] {
            let explain = sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}"));
            let steps: Vec<(i64, i64, i64, String)> = sqlx::query_as(explain).fetch_all(store.pool()).await.unwrap();
            let plan = steps.into_iter().map(|step| step.3).collect::<Vec<_>>().join("\n");
            assert!(plan.contains(index), "{sql}\n{plan}");
            for table in ["check_result", "summary", "r", "s"] {
                assert!(
                    !plan.lines().any(|step| step.starts_with(&format!("SCAN {table}"))),
                    "{sql}\n{plan}"
                );
            }
        }
    }
}
