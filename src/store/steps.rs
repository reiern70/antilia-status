//! The results of a day in steps of some minutes, for the chart of one monitor. Issue #10.

use sqlx::FromRow;

use crate::figures::{Summary, p95};
use crate::store::Store;

/// The most results read, a day of a check every 5 seconds and more.
const MOST: u32 = 20_000;

#[derive(FromRow)]
struct Row {
    checked_at: i64,
    up: bool,
    millis: Option<u32>,
    maintenance: bool,
}

impl Store {
    /// The checks of the monitor `monitor_id` from `from` on, until before `to`, added up in steps of `step`
    /// milliseconds, the oldest first, and all of them as one. A step without a check is left out.
    pub async fn steps(
        &self,
        monitor_id: i64,
        from: i64,
        to: i64,
        step: i64,
    ) -> Result<(Vec<Summary>, Summary), sqlx::Error> {
        // The newest, when there are more than are read.
        let mut rows: Vec<Row> = sqlx::query_as(
            "SELECT checked_at, up, millis, maintenance FROM check_result
             WHERE monitor_id = ? AND checked_at >= ? AND checked_at < ?
             ORDER BY checked_at DESC LIMIT ?",
        )
        .bind(monitor_id)
        .bind(from)
        .bind(to)
        .bind(MOST)
        .fetch_all(self.pool())
        .await?;
        rows.reverse();
        let steps = rows
            .chunk_by(|a, b| a.checked_at.div_euclid(step) == b.checked_at.div_euclid(step))
            .map(|rows| sum(rows[0].checked_at.div_euclid(step) * step, rows))
            .collect();
        Ok((steps, sum(from, &rows)))
    }
}

fn sum(start_at: i64, rows: &[Row]) -> Summary {
    let mut sum = Summary::new(start_at);
    let mut times = Vec::with_capacity(rows.len());
    for row in rows {
        sum.checks += 1;
        if row.maintenance {
            sum.maintenance += 1;
        } else if !row.up {
            sum.failures += 1;
        } else if let Some(millis) = row.millis {
            sum.timed += 1;
            sum.millis_sum += i64::from(millis);
            times.push(millis);
        }
    }
    sum.millis_p95 = p95(&mut times).map(i64::from);
    sum
}
