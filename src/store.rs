//! The monitors and what their checks found, in one SQLite file.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

use crate::check::Outcome;
use crate::monitor::Monitor;

pub const HOUR: i64 = 60 * 60 * 1000;
pub const DAY: i64 = 24 * HOUR;

/// How long each check is kept.
const RESULTS_FOR: i64 = 7 * DAY;

/// How long the totals of the hours are kept: the 90 days of the status page, and some to spare.
const TOTALS_FOR: i64 = 100 * DAY;

/// The checks of a monitor an [`Overview`] brings.
pub const RECENT: u32 = 40;

/// The time now, in milliseconds since the Unix epoch.
pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// A monitor with what its checks found.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Overview {
    #[sqlx(flatten)]
    pub monitor: Monitor,
    pub paused: bool,
    pub last_check_at: Option<i64>,
    pub last_ok: Option<bool>,
    pub last_millis: Option<u32>,
    pub last_failure: Option<String>,
    pub cert_expires_at: Option<i64>,
    /// The last checks, at most [`RECENT`], the oldest first.
    #[sqlx(skip)]
    pub recent: Vec<Point>,
    /// The checks of the last 24 hours, and how many of them failed.
    #[sqlx(skip)]
    pub day: (i64, i64),
}

/// A check, as a chart shows it.
#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct Point {
    pub at: i64,
    pub ok: bool,
    pub millis: Option<u32>,
}

/// The database. Clones share its connections.
#[derive(Clone, Debug)]
pub struct Store {
    pool: SqlitePool,
}

impl Store {
    /// Opens the file at `path`, which is made when there is none, and brings its tables up to date.
    pub async fn open(path: &Path) -> Result<Self, sqlx::Error> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new().max_connections(4).connect_with(options).await?;
        sqlx::migrate!().run(&pool).await?;
        Ok(Self { pool })
    }

    /// Every monitor, by name, with what its checks found until `now`.
    pub async fn overviews(&self, now: i64) -> Result<Vec<Overview>, sqlx::Error> {
        // One transaction, so that the three queries see the same monitors.
        let mut read = self.pool.begin().await?;
        let mut monitors: Vec<Overview> = sqlx::query_as("SELECT * FROM monitor ORDER BY name COLLATE NOCASE, id")
            .fetch_all(&mut *read)
            .await?;
        let recent: Vec<(i64, i64, bool, Option<u32>)> = sqlx::query_as(
            "SELECT m.id, r.at, r.ok, r.millis
             FROM monitor m JOIN check_result r ON r.id IN
                 (SELECT id FROM check_result WHERE monitor_id = m.id ORDER BY at DESC LIMIT ?)
             ORDER BY r.at, r.id",
        )
        .bind(RECENT)
        .fetch_all(&mut *read)
        .await?;
        let totals: Vec<(i64, i64, i64)> = sqlx::query_as(
            "SELECT m.id, SUM(h.checks), SUM(h.failures)
             FROM monitor m JOIN hour_total h ON h.monitor_id = m.id AND h.hour > ?
             GROUP BY m.id",
        )
        .bind(now / HOUR - 24)
        .fetch_all(&mut *read)
        .await?;
        read.commit().await?;

        let mut points: HashMap<i64, Vec<Point>> = HashMap::new();
        for (id, at, ok, millis) in recent {
            points.entry(id).or_default().push(Point { at, ok, millis });
        }
        let totals: HashMap<i64, (i64, i64)> = totals.into_iter().map(|(id, all, failed)| (id, (all, failed))).collect();
        for overview in &mut monitors {
            overview.recent = points.remove(&overview.monitor.id).unwrap_or_default();
            overview.day = totals.get(&overview.monitor.id).copied().unwrap_or_default();
        }
        Ok(monitors)
    }

    /// The settings of the monitor `id`.
    pub async fn find(&self, id: i64) -> Result<Option<Monitor>, sqlx::Error> {
        sqlx::query_as("SELECT * FROM monitor WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Adds a new monitor, or changes one, which is then checked at once. `false` when it was changed or deleted since
    /// its settings were read.
    pub async fn save(&self, monitor: &Monitor) -> Result<bool, sqlx::Error> {
        let query = if monitor.id == 0 {
            sqlx::query(
                "INSERT INTO monitor (name, kind, address, interval_s, timeout_s, statuses, contains, cert_days,
                     allow_private)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )
        } else {
            // What the last check found was of the old settings.
            sqlx::query(
                "UPDATE monitor SET name = ?1, kind = ?2, address = ?3, interval_s = ?4, timeout_s = ?5, statuses = ?6,
                     contains = ?7, cert_days = ?8, allow_private = ?9, revision = revision + 1, next_check_at = 0,
                     last_check_at = NULL, last_ok = NULL, last_millis = NULL, last_failure = NULL,
                     cert_expires_at = NULL
                 WHERE id = ?10 AND revision = ?11",
            )
        };
        let mut query = query
            .bind(&monitor.name)
            .bind(monitor.kind)
            .bind(&monitor.address)
            .bind(monitor.interval_s)
            .bind(monitor.timeout_s)
            .bind(&monitor.statuses)
            .bind(&monitor.contains)
            .bind(monitor.cert_days)
            .bind(monitor.allow_private);
        if monitor.id != 0 {
            query = query.bind(monitor.id).bind(monitor.revision);
        }
        Ok(query.execute(&self.pool).await?.rows_affected() == 1)
    }

    /// Stops the checks of a monitor, or starts them again, with one at once.
    pub async fn set_paused(&self, id: i64, paused: bool) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE monitor SET paused = ?, revision = revision + 1, next_check_at = 0 WHERE id = ?")
            .bind(paused)
            .bind(id)
            .execute(&self.pool)
            .await
            .map(drop)
    }

    /// Has a monitor checked at once.
    pub async fn check_now(&self, id: i64) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE monitor SET next_check_at = 0 WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map(drop)
    }

    /// Deletes a monitor with all its checks.
    pub async fn delete(&self, id: i64) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM monitor WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map(drop)
    }

    /// Takes the monitors due at `now`, at most `limit`, and sets when each is due next.
    ///
    /// One due later than its interval allows is due too: the clock was set back since.
    pub async fn take_due(&self, now: i64, limit: usize) -> Result<Vec<Monitor>, sqlx::Error> {
        sqlx::query_as(
            "UPDATE monitor SET next_check_at = ?1 + interval_s * 1000
             WHERE id IN (
                 SELECT id FROM monitor
                 WHERE NOT paused AND (next_check_at <= ?1 OR next_check_at > ?1 + interval_s * 1000)
                 ORDER BY next_check_at LIMIT ?2)
             RETURNING *",
        )
        .bind(now)
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await
    }

    /// When the next monitor is due.
    pub async fn next_due(&self) -> Result<Option<i64>, sqlx::Error> {
        sqlx::query_scalar("SELECT MIN(next_check_at) FROM monitor WHERE NOT paused")
            .fetch_one(&self.pool)
            .await
    }

    /// Keeps what a check of `monitor` at `at` found. `false` when the monitor was changed, paused or deleted while it
    /// was checked: then the outcome is of a monitor that is no more, and is not kept.
    pub async fn record(&self, monitor: &Monitor, at: i64, outcome: &Outcome) -> Result<bool, sqlx::Error> {
        let ok = outcome.failure.is_none();
        // Dropped on an error, which rolls it back.
        let mut write = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let updated = sqlx::query(
            "UPDATE monitor SET last_check_at = ?, last_ok = ?, last_millis = ?, last_failure = ?,
                 cert_expires_at = coalesce(?, cert_expires_at)
             WHERE id = ? AND revision = ?",
        )
        .bind(at)
        .bind(ok)
        .bind(outcome.millis)
        .bind(&outcome.failure)
        .bind(outcome.cert_expires_at)
        .bind(monitor.id)
        .bind(monitor.revision)
        .execute(&mut *write)
        .await?;
        if updated.rows_affected() == 0 {
            return Ok(false);
        }
        sqlx::query("INSERT INTO check_result (monitor_id, at, ok, millis, status, failure) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(monitor.id)
            .bind(at)
            .bind(ok)
            .bind(outcome.millis)
            .bind(outcome.status)
            .bind(&outcome.failure)
            .execute(&mut *write)
            .await?;
        sqlx::query(
            "INSERT INTO hour_total (monitor_id, hour, checks, failures) VALUES (?1, ?2, 1, ?3)
             ON CONFLICT DO UPDATE SET checks = checks + 1, failures = failures + ?3",
        )
        .bind(monitor.id)
        .bind(at / HOUR)
        .bind(i64::from(!ok))
        .execute(&mut *write)
        .await?;
        write.commit().await?;
        Ok(true)
    }

    /// Deletes the checks and the totals that are too old to keep at `now`.
    pub async fn forget_old(&self, now: i64) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM check_result WHERE at < ?")
            .bind(now - RESULTS_FOR)
            .execute(&self.pool)
            .await?;
        sqlx::query("DELETE FROM hour_total WHERE hour < ?")
            .bind((now - TOTALS_FOR) / HOUR)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
