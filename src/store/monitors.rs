//! The monitors' settings (issue #8), and which are due (issue #5).

use sqlx::SqliteConnection;

use crate::monitor::Monitor;
use crate::state::State;
use crate::store::Store;
use crate::{blind, incidents, now};

/// A monitor with what its last check found, for a list.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Listed {
    #[sqlx(flatten)]
    pub monitor: Monitor,
    /// `None` before the first check.
    pub up: Option<bool>,
    /// The response time of its last check.
    pub millis: Option<u32>,
    #[sqlx(skip)]
    pub state: State,
}

/// When a monitor that is not paused is to be checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct Planned {
    pub id: i64,
    /// `0` when it is not planned yet: the monitor is new, or its settings changed.
    pub next_check_at: i64,
    pub interval_s: u32,
    pub timeout_s: u32,
}

impl Store {
    /// The first `limit` monitors, by name, whose name, address or group holds `text`; any when it is empty.
    pub async fn monitors_with(&self, text: &str, limit: u32) -> Result<Vec<Listed>, sqlx::Error> {
        let mut found: Vec<Listed> = sqlx::query_as(
            "SELECT monitor.*, monitor_state.up, monitor_state.millis
             FROM monitor JOIN monitor_state ON monitor_state.monitor_id = monitor.id
             WHERE ?1 = '' OR instr(lower(name), lower(?1)) OR instr(lower(address), lower(?1))
                 OR instr(lower(public_group), lower(?1))
             ORDER BY name COLLATE NOCASE, id
             LIMIT ?2",
        )
        .bind(text)
        .bind(limit)
        .fetch_all(self.pool())
        .await?;
        let states = self.states(None, now()).await?;
        for row in &mut found {
            row.state = states.get(&row.monitor.id).copied().unwrap_or_default();
        }
        Ok(found)
    }

    /// How many monitors [`monitors_with`](Self::monitors_with) finds.
    pub async fn count_monitors_with(&self, text: &str) -> Result<u64, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT count(*) FROM monitor
             WHERE ?1 = '' OR instr(lower(name), lower(?1)) OR instr(lower(address), lower(?1))
                 OR instr(lower(public_group), lower(?1))",
        )
        .bind(text)
        .fetch_one(self.pool())
        .await
    }

    /// How many monitors are of the plugin `kind`.
    pub async fn count_monitors_of(&self, kind: &str) -> Result<u64, sqlx::Error> {
        sqlx::query_scalar("SELECT count(*) FROM monitor WHERE kind = ?")
            .bind(kind)
            .fetch_one(self.pool())
            .await
    }

    /// When each monitor that is not paused is to be checked, the first ones first.
    pub async fn planned(&self) -> Result<Vec<Planned>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id, next_check_at, interval_s, timeout_s
             FROM monitor JOIN monitor_state ON monitor_id = id
             WHERE NOT paused
             ORDER BY next_check_at, id",
        )
        .fetch_all(self.pool())
        .await
    }

    /// The settings of the monitor `id`.
    pub async fn monitor(&self, id: i64) -> Result<Option<Monitor>, sqlx::Error> {
        sqlx::query_as("SELECT * FROM monitor WHERE id = ?")
            .bind(id)
            .fetch_optional(self.pool())
            .await
    }

    /// Adds `monitor`, whose id is not looked at, with its state; gives its id.
    pub async fn add_monitor(&self, monitor: &Monitor) -> Result<i64, sqlx::Error> {
        let mut write = self.write().await?;
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO monitor (name, kind, address, settings, interval_s, timeout_s, paused, failures_to_open,
                 report_key, public, public_name, public_group)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             RETURNING id",
        )
        .bind(&monitor.name)
        .bind(&monitor.kind)
        .bind(&monitor.address)
        .bind(monitor.settings.to_json())
        .bind(monitor.interval_s)
        .bind(monitor.timeout_s)
        .bind(monitor.paused)
        .bind(monitor.failures_to_open)
        .bind(&monitor.report_key)
        .bind(monitor.public)
        .bind(&monitor.public_name)
        .bind(&monitor.public_group)
        .fetch_one(&mut *write)
        .await?;
        sqlx::query("INSERT INTO monitor_state (monitor_id) VALUES (?)")
            .bind(id)
            .execute(&mut *write)
            .await?;
        write.commit().await?;
        Ok(id)
    }

    /// Writes the settings of `monitor`, but for its kind, `paused` and `report_key`, which do not change here. `false`,
    /// and nothing written, when it is gone or was changed since the revision given.
    pub async fn save_monitor(&self, monitor: &Monitor) -> Result<bool, sqlx::Error> {
        let mut write = self.write().await?;
        let before: Option<Monitor> = sqlx::query_as("SELECT * FROM monitor WHERE id = ? AND revision = ?")
            .bind(monitor.id)
            .bind(monitor.revision)
            .fetch_optional(&mut *write)
            .await?;
        let Some(before) = before else { return Ok(false) };
        sqlx::query(
            "UPDATE monitor SET revision = revision + 1, name = ?, address = ?, settings = ?, interval_s = ?,
                 timeout_s = ?, failures_to_open = ?, public = ?, public_name = ?, public_group = ?
             WHERE id = ?",
        )
        .bind(&monitor.name)
        .bind(&monitor.address)
        .bind(monitor.settings.to_json())
        .bind(monitor.interval_s)
        .bind(monitor.timeout_s)
        .bind(monitor.failures_to_open)
        .bind(monitor.public)
        .bind(&monitor.public_name)
        .bind(&monitor.public_group)
        .bind(monitor.id)
        .execute(&mut *write)
        .await?;
        if checks_otherwise(&before, monitor) {
            forget_last_result(&mut write, monitor.id).await?;
        } else if !before.is_reported() {
            // The check that may be running records nothing, as the revision grew: another one takes its place. A job
            // keeps its time, which would be a whole interval from now: it would be found late as much later.
            check_now(&mut write, monitor.id).await?;
        }
        if monitor.public && !before.public {
            incidents::monitor_published(&mut write, &before, monitor).await?;
        }
        write.commit().await?;
        Ok(true)
    }

    /// Pauses the monitor `id`, or resumes it. `false` when it is gone, or was so already.
    pub async fn pause_monitor(&self, id: i64, paused: bool) -> Result<bool, sqlx::Error> {
        let mut write = self.write().await?;
        let changed =
            sqlx::query("UPDATE monitor SET paused = ?1, revision = revision + 1 WHERE id = ?2 AND paused <> ?1")
                .bind(paused)
                .bind(id)
                .execute(&mut *write)
                .await?
                .rows_affected()
                == 1;
        if changed {
            if paused {
                incidents::monitor_paused(&mut write, id, now()).await?;
                blind::monitor_paused(&mut write, id, now()).await?;
            }
            forget_last_result(&mut write, id).await?;
        }
        write.commit().await?;
        Ok(changed)
    }

    /// Gives the monitor `id`, a job that reports, another secret. `false` when it is gone, or is no such monitor.
    pub async fn change_report_key(&self, id: i64, key: &str) -> Result<bool, sqlx::Error> {
        let changed = sqlx::query("UPDATE monitor SET report_key = ? WHERE id = ? AND report_key IS NOT NULL")
            .bind(key)
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(changed.rows_affected() == 1)
    }

    /// Deletes the monitor `id`, with its results and its incidents. `false` when it is gone already.
    pub async fn delete_monitor(&self, id: i64) -> Result<bool, sqlx::Error> {
        let deleted = sqlx::query("DELETE FROM monitor WHERE id = ?")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(deleted.rows_affected() == 1)
    }
}

/// Whether a check of `after` may find another thing than one of `before`: more than its names changed.
fn checks_otherwise(before: &Monitor, after: &Monitor) -> bool {
    let named_as_before = Monitor {
        revision: before.revision,
        name: before.name.clone(),
        paused: before.paused,
        report_key: before.report_key.clone(),
        public: before.public,
        public_name: before.public_name.clone(),
        public_group: before.public_group.clone(),
        ..after.clone()
    };
    named_as_before != *before
}

/// Has the scheduler plan the monitor `id` again.
async fn check_now(write: &mut SqliteConnection, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE monitor_state SET next_check_at = 0 WHERE monitor_id = ?")
        .bind(id)
        .execute(write)
        .await?;
    Ok(())
}

/// Forgets what the last check of the monitor `id` found, which is of other settings, and has it planned again.
async fn forget_last_result(write: &mut SqliteConnection, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE monitor_state SET next_check_at = 0, failures_in_row = 0, checked_at = NULL, up = NULL, millis = NULL,
             reason = NULL, expires_at = NULL, cannot_check = NULL, cannot_check_in_row = 0
         WHERE monitor_id = ?",
    )
    .bind(id)
    .execute(write)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::Plugins;

    #[test]
    fn a_name_checks_nothing_otherwise() {
        let before = Monitor::new(Plugins::built_in().get("http").unwrap().about());
        let renamed = Monitor {
            name: "Shop".into(),
            public: true,
            public_group: "Shops".into(),
            ..before.clone()
        };
        assert!(!checks_otherwise(&before, &renamed));
        let moved = Monitor {
            settings: before.settings.clone().with("address", "https://example.com"),
            ..before.clone()
        };
        assert!(checks_otherwise(&before, &moved));
    }
}
