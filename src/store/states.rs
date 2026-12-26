//! How each monitor is, for every page that says it. Issues #9 and #15.

use std::collections::BTreeMap;

use sqlx::SqliteConnection;

use crate::maintenance;
use crate::state::{Facts, State};
use crate::store::Store;

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    paused: bool,
    up: Option<bool>,
    incident_open: bool,
    cannot_check: bool,
}

impl Store {
    /// How every monitor is at `now`, by its id, or the monitor `only` alone.
    pub async fn states(&self, only: Option<i64>, now: i64) -> Result<BTreeMap<i64, State>, sqlx::Error> {
        let mut read = self.pool().begin().await?;
        let states = states(&mut read, only, now).await?;
        read.commit().await?;
        Ok(states)
    }
}

/// As [`Store::states`], within a transaction.
pub(super) async fn states(
    read: &mut SqliteConnection,
    only: Option<i64>,
    now: i64,
) -> Result<BTreeMap<i64, State>, sqlx::Error> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT m.id, m.paused, s.up, s.cannot_check IS NOT NULL AS cannot_check,
             EXISTS (SELECT 1 FROM incident i WHERE i.monitor_id = m.id AND i.closed_at IS NULL AND NOT i.by_hand)
                 AS incident_open
         FROM monitor m JOIN monitor_state s ON s.monitor_id = m.id
         WHERE ?1 IS NULL OR m.id = ?1",
    )
    .bind(only)
    .fetch_all(&mut *read)
    .await?;
    let maintained = maintenance::monitors_in(read, now).await?;
    let state = |row: Row| {
        let facts = Facts {
            paused: row.paused,
            in_maintenance: maintained.contains(&row.id),
            incident_open: row.incident_open,
            cannot_check: row.cannot_check,
            up: row.up,
        };
        (row.id, State::of(facts))
    };
    Ok(rows.into_iter().map(state).collect())
}
