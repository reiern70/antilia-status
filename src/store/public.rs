//! What the public page shows. Issue #15.
//!
//! Every query here names its columns, and only those anyone may see: an address, a reason or a key is never read, so it
//! cannot be shown by mistake.

use sqlx::{Sqlite, Transaction};

use crate::figures::Summary;
use crate::maintenance;
use crate::store::Store;

/// The most incidents of each list, and the most notes of an incident, the newest.
const INCIDENTS: i64 = 50;
const NOTES: i64 = 20;

/// How a monitor of the public page is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublicState {
    /// It answers, or has failed too few times in a row to open an incident.
    Up,
    /// Its checks opened an incident, which is still open.
    Down,
    /// It is in planned maintenance.
    Maintenance,
    Paused,
    /// It was never checked.
    New,
}

/// A monitor of the public page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicMonitor {
    pub id: i64,
    /// The name chosen for the page, or the monitor's own when none was.
    pub name: String,
    /// The group, or nothing.
    pub group: String,
    pub state: PublicState,
    /// The summaries of the days asked for, the oldest first; a day without checks has none.
    pub days: Vec<Summary>,
}

/// An incident of the public page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicIncident {
    pub id: i64,
    pub title: String,
    /// The name of its monitor, when it is of one.
    pub monitor: Option<String>,
    pub opened_at: i64,
    pub closed_at: Option<i64>,
    /// The newest first.
    pub notes: Vec<PublicNote>,
}

/// What an administrator wrote of an incident.
#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct PublicNote {
    pub written_at: i64,
    pub text: String,
}

/// The monitors and the incidents of the public page, at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Public {
    /// By group, those without one last, and by name.
    pub monitors: Vec<PublicMonitor>,
    /// Those still open, the newest first.
    pub open: Vec<PublicIncident>,
    /// Those that closed, the newest first.
    pub closed: Vec<PublicIncident>,
}

#[derive(sqlx::FromRow)]
struct MonitorRow {
    id: i64,
    name: String,
    public_group: String,
    paused: bool,
    checked: bool,
    down: bool,
}

#[derive(sqlx::FromRow)]
struct DayRow {
    monitor_id: i64,
    #[sqlx(flatten)]
    day: Summary,
}

#[derive(sqlx::FromRow)]
struct IncidentRow {
    id: i64,
    title: String,
    monitor: Option<String>,
    opened_at: i64,
    closed_at: Option<i64>,
}

impl Store {
    /// What the public page shows at `now`, with the days and the closed incidents since `since`.
    pub async fn public(&self, now: i64, since: i64) -> Result<Public, sqlx::Error> {
        // One transaction, so that a monitor shown as down has its incident below it.
        let mut read = self.pool().begin().await?;
        let monitors = monitors(&mut read, now, since).await?;
        let open: Vec<IncidentRow> = sqlx::query_as(
            "SELECT i.id, substr(i.title, 1, 200) AS title, i.opened_at, i.closed_at,
                 CASE WHEN m.public_name <> '' THEN m.public_name ELSE m.name END AS monitor
             FROM incident i LEFT JOIN monitor m ON m.id = i.monitor_id
             WHERE i.public AND (i.monitor_id IS NULL OR m.public) AND i.closed_at IS NULL
             ORDER BY i.opened_at DESC, i.id DESC LIMIT ?",
        )
        .bind(INCIDENTS)
        .fetch_all(&mut *read)
        .await?;
        let closed: Vec<IncidentRow> = sqlx::query_as(
            "SELECT i.id, substr(i.title, 1, 200) AS title, i.opened_at, i.closed_at,
                 CASE WHEN m.public_name <> '' THEN m.public_name ELSE m.name END AS monitor
             FROM incident i LEFT JOIN monitor m ON m.id = i.monitor_id
             WHERE i.public AND (i.monitor_id IS NULL OR m.public) AND i.closed_at >= ?
             ORDER BY i.opened_at DESC, i.id DESC LIMIT ?",
        )
        .bind(since)
        .bind(INCIDENTS)
        .fetch_all(&mut *read)
        .await?;
        let shown = Public {
            monitors,
            open: with_notes(&mut read, open).await?,
            closed: with_notes(&mut read, closed).await?,
        };
        read.commit().await?;
        Ok(shown)
    }
}

async fn monitors(
    read: &mut Transaction<'static, Sqlite>,
    now: i64,
    since: i64,
) -> Result<Vec<PublicMonitor>, sqlx::Error> {
    let rows: Vec<MonitorRow> = sqlx::query_as(
        "SELECT m.id, CASE WHEN m.public_name <> '' THEN m.public_name ELSE m.name END AS name, m.public_group, m.paused,
             s.checked_at IS NOT NULL AS checked,
             EXISTS (SELECT 1 FROM incident i WHERE i.monitor_id = m.id AND i.closed_at IS NULL AND NOT i.by_hand)
                 AS down
         FROM monitor m LEFT JOIN monitor_state s ON s.monitor_id = m.id
         WHERE m.public
         ORDER BY m.public_group = '', m.public_group COLLATE NOCASE, m.public_group, name COLLATE NOCASE, m.id",
    )
    .fetch_all(&mut **read)
    .await?;
    let mut monitors = Vec::with_capacity(rows.len());
    for row in rows {
        let state = if row.paused {
            PublicState::Paused
        } else if maintenance::is_on(&mut *read, row.id, now).await? {
            PublicState::Maintenance
        } else if row.down {
            PublicState::Down
        } else if row.checked {
            PublicState::Up
        } else {
            PublicState::New
        };
        monitors.push(PublicMonitor {
            id: row.id,
            name: row.name,
            group: row.public_group,
            state,
            days: Vec::new(),
        });
    }

    let days: Vec<DayRow> = sqlx::query_as(
        "SELECT d.monitor_id, d.start_at, d.checks, d.failures, d.maintenance, d.timed, d.millis_sum, d.millis_p95
         FROM monitor m JOIN summary d ON d.monitor_id = m.id
         WHERE m.public AND d.span = 'day' AND d.start_at BETWEEN ? AND ?
         ORDER BY d.monitor_id, d.start_at",
    )
    .bind(since)
    .bind(now)
    .fetch_all(&mut **read)
    .await?;
    for days in days.chunk_by(|a, b| a.monitor_id == b.monitor_id) {
        if let Some(monitor) = monitors.iter_mut().find(|monitor| monitor.id == days[0].monitor_id) {
            monitor.days = days.iter().map(|row| row.day).collect();
        }
    }
    Ok(monitors)
}

async fn with_notes(
    read: &mut Transaction<'static, Sqlite>,
    rows: Vec<IncidentRow>,
) -> Result<Vec<PublicIncident>, sqlx::Error> {
    let mut incidents = Vec::with_capacity(rows.len());
    for row in rows {
        let notes = sqlx::query_as(
            "SELECT written_at, substr(text, 1, 5000) AS text FROM incident_note
             WHERE incident_id = ? ORDER BY written_at DESC, id DESC LIMIT ?",
        )
        .bind(row.id)
        .bind(NOTES)
        .fetch_all(&mut **read)
        .await?;
        incidents.push(PublicIncident {
            id: row.id,
            title: row.title,
            monitor: row.monitor,
            opened_at: row.opened_at,
            closed_at: row.closed_at,
            notes,
        });
    }
    Ok(incidents)
}
