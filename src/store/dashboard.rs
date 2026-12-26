//! What the dashboard shows of every monitor. Issue #9.

use std::collections::BTreeMap;

use crate::chart::Point;
use crate::figures::Summary;
use crate::monitor::Monitor;
use crate::store::Store;

/// A monitor as the dashboard shows it.
#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct Watched {
    #[sqlx(flatten)]
    pub monitor: Monitor,
    pub failures_in_row: u32,
    /// Whether the last check went well, `None` before the first.
    pub up: Option<bool>,
    pub millis: Option<u32>,
    pub cert_expires_at: Option<i64>,
    /// The checks since the time asked for, as one period.
    #[sqlx(flatten)]
    pub last_day: Summary,
}

#[derive(sqlx::FromRow)]
struct PointOf {
    monitor_id: i64,
    #[sqlx(flatten)]
    point: Point,
}

impl Store {
    /// Every monitor, by name, with its state and the checks of the hours that began at `since` or later.
    pub async fn watched(&self, since: i64) -> Result<Vec<Watched>, sqlx::Error> {
        sqlx::query_as(
            "SELECT m.*, s.failures_in_row, s.up, s.millis, s.cert_expires_at,
                 COALESCE(h.start_at, 0) AS start_at, COALESCE(h.checks, 0) AS checks,
                 COALESCE(h.failures, 0) AS failures, COALESCE(h.maintenance, 0) AS maintenance,
                 COALESCE(h.timed, 0) AS timed, COALESCE(h.millis_sum, 0) AS millis_sum, NULL AS millis_p95
             FROM monitor m
             JOIN monitor_state s ON s.monitor_id = m.id
             LEFT JOIN (
                 -- From each monitor to its own hours, by the key, however many hours are kept: a CROSS JOIN keeps its order.
                 SELECT h.monitor_id, MIN(h.start_at) AS start_at, SUM(h.checks) AS checks,
                     SUM(h.failures) AS failures, SUM(h.maintenance) AS maintenance, SUM(h.timed) AS timed,
                     SUM(h.millis_sum) AS millis_sum
                 FROM monitor w
                 CROSS JOIN summary h ON h.monitor_id = w.id AND h.span = 'hour' AND h.start_at >= ?
                 GROUP BY w.id
             ) h ON h.monitor_id = m.id
             ORDER BY m.name COLLATE NOCASE, m.id",
        )
        .bind(since)
        .fetch_all(self.pool())
        .await
    }

    /// The last `count` results of each monitor, the oldest first.
    pub async fn last_points(&self, count: usize) -> Result<BTreeMap<i64, Vec<Point>>, sqlx::Error> {
        let found: Vec<PointOf> = sqlx::query_as(
            "SELECT r.monitor_id, r.checked_at, r.up, r.millis
             FROM monitor m
             JOIN check_result r ON r.id IN (
                 SELECT id FROM check_result WHERE monitor_id = m.id ORDER BY checked_at DESC, id DESC LIMIT ?
             )
             ORDER BY r.monitor_id, r.checked_at, r.id",
        )
        .bind(i64::try_from(count).unwrap_or(i64::MAX))
        .fetch_all(self.pool())
        .await?;
        let mut points: BTreeMap<i64, Vec<Point>> = BTreeMap::new();
        for PointOf { monitor_id, point } in found {
            points.entry(monitor_id).or_default().push(point);
        }
        Ok(points)
    }
}
