//! The planned maintenances. Issue #17.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::maintenance::{Maintenance, PublicMaintenance};
use crate::store::Store;

/// The most maintenances [`Store::maintenances`] gives.
const MOST: u32 = 500;

/// A monitor a maintenance is of, or may be.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct MaintainedMonitor {
    pub id: i64,
    pub name: String,
}

/// A maintenance, and the monitors it is of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedMaintenance {
    pub maintenance: Maintenance,
    pub monitors: Vec<MaintainedMonitor>,
}

#[derive(sqlx::FromRow)]
struct OfMonitor {
    #[sqlx(flatten)]
    maintenance: Maintenance,
    monitor_id: Option<i64>,
    monitor_name: Option<String>,
}

impl Store {
    /// The maintenances with their monitors: those that repeat, then the others from the last to end, 500 at most.
    pub async fn maintenances(&self) -> Result<Vec<PlannedMaintenance>, sqlx::Error> {
        let rows: Vec<OfMonitor> = sqlx::query_as(
            "SELECT planned.*, monitor.id AS monitor_id, monitor.name AS monitor_name
             FROM (SELECT * FROM maintenance ORDER BY repeats = 'never', ends_at DESC, id LIMIT ?) AS planned
             LEFT JOIN maintenance_monitor ON maintenance_monitor.maintenance_id = planned.id
             LEFT JOIN monitor ON monitor.id = maintenance_monitor.monitor_id
             ORDER BY planned.repeats = 'never', planned.ends_at DESC, planned.id, monitor.name, monitor.id",
        )
        .bind(MOST)
        .fetch_all(self.pool())
        .await?;
        let mut all: Vec<PlannedMaintenance> = Vec::new();
        for row in rows {
            if all.last().is_none_or(|last| last.maintenance.id != row.maintenance.id) {
                all.push(PlannedMaintenance {
                    maintenance: row.maintenance,
                    monitors: Vec::new(),
                });
            }
            if let (Some(last), Some(id), Some(name)) = (all.last_mut(), row.monitor_id, row.monitor_name) {
                last.monitors.push(MaintainedMonitor { id, name });
            }
        }
        Ok(all)
    }

    /// The maintenances that are on at `now`, and when the next one begins or ends.
    pub async fn maintenances_on(&self, now: i64) -> Result<(BTreeSet<i64>, Option<i64>), sqlx::Error> {
        let to_come: Vec<Maintenance> =
            sqlx::query_as("SELECT * FROM maintenance WHERE repeats <> 'never' OR ends_at > ?")
                .bind(now)
                .fetch_all(self.pool())
                .await?;
        let mut on = BTreeSet::new();
        let mut next = None;
        for maintenance in &to_come {
            let Some(period) = maintenance.period_from(now) else {
                continue;
            };
            let changes_at = if period.is_on(now) {
                on.insert(maintenance.id);
                period.ends_at
            } else {
                period.starts_at
            };
            next = Some(next.map_or(changes_at, |next: i64| next.min(changes_at)));
        }
        Ok((on, next))
    }

    /// The monitors a maintenance may be of: all of them, by name.
    pub async fn maintainable_monitors(&self) -> Result<Vec<MaintainedMonitor>, sqlx::Error> {
        sqlx::query_as("SELECT id, name FROM monitor ORDER BY name, id")
            .fetch_all(self.pool())
            .await
    }

    /// Adds `maintenance` when its id is `0`, or changes it, for `monitors`, of which one deleted meanwhile is left
    /// out. Gives its id, or `None` when it is no longer there to change.
    pub async fn save_maintenance(
        &self,
        maintenance: &Maintenance,
        monitors: &[i64],
    ) -> Result<Option<i64>, sqlx::Error> {
        let mut write = self.write().await?;
        // A NULL id has the database give one.
        let id: Option<i64> = sqlx::query_scalar(if maintenance.id == 0 {
            "INSERT INTO maintenance (title, starts_at, ends_at, repeats, zone, id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             RETURNING id"
        } else {
            "UPDATE maintenance SET title = ?1, starts_at = ?2, ends_at = ?3, repeats = ?4, zone = ?5 WHERE id = ?6
             RETURNING id"
        })
        .bind(&maintenance.title)
        .bind(maintenance.starts_at)
        .bind(maintenance.ends_at)
        .bind(maintenance.repeats)
        .bind(&maintenance.zone)
        .bind((maintenance.id != 0).then_some(maintenance.id))
        .fetch_optional(&mut *write)
        .await?;
        let Some(id) = id else { return Ok(None) };
        sqlx::query("DELETE FROM maintenance_monitor WHERE maintenance_id = ?")
            .bind(id)
            .execute(&mut *write)
            .await?;
        for monitor in monitors {
            sqlx::query("INSERT OR IGNORE INTO maintenance_monitor SELECT ?, id FROM monitor WHERE id = ?")
                .bind(id)
                .bind(monitor)
                .execute(&mut *write)
                .await?;
        }
        write.commit().await?;
        Ok(Some(id))
    }

    /// Deletes the maintenance `id`, if it is still there. What was checked during it stays as it was recorded.
    pub async fn delete_maintenance(&self, id: i64) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM maintenance WHERE id = ?")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// The maintenances of public monitors that are on at `now` or begin before `until`, the first to begin first, for
    /// the public page: with the names it gives the monitors, and nothing of those it does not show.
    pub async fn public_maintenances(&self, now: i64, until: i64) -> Result<Vec<PublicMaintenance>, sqlx::Error> {
        let rows: Vec<OfMonitor> = sqlx::query_as(
            "SELECT maintenance.*, monitor.id AS monitor_id,
                 CASE monitor.public_name WHEN '' THEN monitor.name ELSE monitor.public_name END AS monitor_name
             FROM maintenance
             JOIN maintenance_monitor ON maintenance_monitor.maintenance_id = maintenance.id
             JOIN monitor ON monitor.id = maintenance_monitor.monitor_id
             WHERE monitor.public AND maintenance.starts_at < max(?2, ?1 + 1)
                 AND (maintenance.repeats <> 'never' OR maintenance.ends_at > ?1)
             ORDER BY maintenance.id, monitor_name, monitor.id",
        )
        .bind(now)
        .bind(until)
        .fetch_all(self.pool())
        .await?;
        let mut shown: Vec<(i64, PublicMaintenance)> = Vec::new();
        for OfMonitor {
            maintenance,
            monitor_name,
            ..
        } in rows
        {
            if shown.last().is_none_or(|(id, _)| *id != maintenance.id) {
                let Some(period) = maintenance.period_from(now) else {
                    continue;
                };
                if !period.is_on(now) && period.starts_at >= until {
                    continue;
                }
                shown.push((
                    maintenance.id,
                    PublicMaintenance {
                        title: maintenance.title,
                        starts_at: period.starts_at,
                        ends_at: period.ends_at,
                        zone: maintenance.zone,
                        monitors: Vec::new(),
                    },
                ));
            }
            if let Some((_, last)) = shown.last_mut() {
                last.monitors.extend(monitor_name);
            }
        }
        let mut shown: Vec<_> = shown.into_iter().map(|(_, maintenance)| maintenance).collect();
        shown.sort_by_key(|maintenance| maintenance.starts_at);
        Ok(shown)
    }
}
