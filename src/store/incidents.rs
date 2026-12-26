//! The incidents and their notes, for the pages of an administrator, and the incidents opened by hand. Issue #12.
//! Those of the checks are opened and closed in `incidents::follow`.

use crate::alerts::queue;
use crate::incidents::{Incident, IncidentEvent, IncidentNote};
use crate::store::Store;

/// An incident to open by hand.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewIncident {
    /// `None` for one that is of no one monitor.
    pub monitor_id: Option<i64>,
    pub title: String,
    pub public: bool,
    /// The first note, or nothing.
    pub note: String,
    /// Whether the channels are told that it opened, and later that it closed.
    pub alert: bool,
}

/// An incident with the name of its monitor, when it is of one.
#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct NamedIncident {
    #[sqlx(flatten)]
    pub incident: Incident,
    pub monitor_name: Option<String>,
    /// Whether the public page shows its monitor; without that it does not show the incident.
    pub monitor_public: Option<bool>,
}

impl NamedIncident {
    /// Whether the public page shows it.
    pub fn is_shown(&self) -> bool {
        self.incident.public && self.monitor_public != Some(false)
    }
}

/// The order of a list of incidents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IncidentOrder {
    /// The open ones, then the closed ones, each newest first.
    #[default]
    OpenFirst,
    /// The closed ones, then the open ones, each newest first.
    ClosedFirst,
    NewestFirst,
    OldestFirst,
    /// By title, from A to Z.
    Title,
    /// By title, from Z to A.
    TitleBackwards,
}

impl IncidentOrder {
    fn sql(self) -> &'static str {
        match self {
            Self::OpenFirst => "closed_at IS NOT NULL, opened_at DESC, incident.id DESC",
            Self::ClosedFirst => "closed_at IS NULL, opened_at DESC, incident.id DESC",
            Self::NewestFirst => "opened_at DESC, incident.id DESC",
            Self::OldestFirst => "opened_at, incident.id",
            Self::Title => "title COLLATE NOCASE, incident.id",
            Self::TitleBackwards => "title COLLATE NOCASE DESC, incident.id DESC",
        }
    }
}

/// The incidents that hold the text `?1`, with the monitor of each.
const INCIDENTS_WITH: &str = "FROM incident LEFT JOIN monitor ON monitor.id = incident.monitor_id
     WHERE ?1 = '' OR instr(lower(title), lower(?1)) OR instr(lower(coalesce(reason, '')), lower(?1))
         OR instr(lower(coalesce(monitor.name, '')), lower(?1))";

/// A monitor to choose from.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, sqlx::FromRow)]
pub struct MonitorName {
    pub id: i64,
    pub name: String,
}

/// What closing an incident by hand did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClosedByHand {
    /// It is not there, is closed already, or is one the checks close.
    No,
    Yes {
        /// Whether alerts of it wait to be sent.
        alerted: bool,
    },
}

impl Store {
    /// How many incidents [`incidents`](Self::incidents) finds.
    pub async fn count_incidents(&self, text: &str) -> Result<u64, sqlx::Error> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) {INCIDENTS_WITH}")))
            .bind(text)
            .fetch_one(self.pool())
            .await
    }

    /// At most `limit` incidents after the first `skip`, in `order`: those whose title, reason or monitor's name holds
    /// `text`, all when it is empty.
    pub async fn incidents(
        &self,
        text: &str,
        order: IncidentOrder,
        limit: u64,
        skip: u64,
    ) -> Result<Vec<NamedIncident>, sqlx::Error> {
        let order = order.sql();
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT incident.*, monitor.name AS monitor_name, monitor.public AS monitor_public
             {INCIDENTS_WITH} ORDER BY {order} LIMIT ?2 OFFSET ?3"
        )))
        .bind(text)
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .bind(i64::try_from(skip).unwrap_or(i64::MAX))
        .fetch_all(self.pool())
        .await
    }

    /// At most `limit` incidents of the monitor `monitor_id`, newest first.
    pub async fn incidents_of(&self, monitor_id: i64, limit: u32) -> Result<Vec<Incident>, sqlx::Error> {
        sqlx::query_as("SELECT * FROM incident WHERE monitor_id = ? ORDER BY opened_at DESC, id DESC LIMIT ?")
            .bind(monitor_id)
            .bind(limit)
            .fetch_all(self.pool())
            .await
    }

    /// The incident `id`.
    pub async fn incident(&self, id: i64) -> Result<Option<NamedIncident>, sqlx::Error> {
        sqlx::query_as(
            "SELECT incident.*, monitor.name AS monitor_name, monitor.public AS monitor_public
             FROM incident LEFT JOIN monitor ON monitor.id = incident.monitor_id
             WHERE incident.id = ?",
        )
        .bind(id)
        .fetch_optional(self.pool())
        .await
    }

    /// The notes of the incident `incident_id`, newest first.
    pub async fn incident_notes(&self, incident_id: i64) -> Result<Vec<IncidentNote>, sqlx::Error> {
        sqlx::query_as("SELECT * FROM incident_note WHERE incident_id = ? ORDER BY written_at DESC, id DESC")
            .bind(incident_id)
            .fetch_all(self.pool())
            .await
    }

    /// The monitors an incident can be of, by name.
    pub async fn monitor_names(&self) -> Result<Vec<MonitorName>, sqlx::Error> {
        sqlx::query_as("SELECT id, name FROM monitor ORDER BY name COLLATE NOCASE, id")
            .fetch_all(self.pool())
            .await
    }

    /// Opens `new` at `at`, with its first note and its alerts; gives its id, or `None` when its monitor is gone.
    pub async fn open_incident(&self, new: &NewIncident, at: i64) -> Result<Option<i64>, sqlx::Error> {
        let mut write = self.write().await?;
        let id: Option<i64> = sqlx::query_scalar(
            "INSERT INTO incident (monitor_id, title, by_hand, public, opened_at)
             SELECT ?1, ?2, 1, ?3, ?4
             WHERE ?1 IS NULL OR EXISTS (SELECT 1 FROM monitor WHERE id = ?1)
             RETURNING id",
        )
        .bind(new.monitor_id)
        .bind(&new.title)
        .bind(new.public)
        .bind(at)
        .fetch_optional(&mut *write)
        .await?;
        let Some(id) = id else { return Ok(None) };
        if !new.note.is_empty() {
            sqlx::query("INSERT INTO incident_note (incident_id, written_at, text) VALUES (?, ?, ?)")
                .bind(id)
                .bind(at)
                .bind(&new.note)
                .execute(&mut *write)
                .await?;
        }
        if new.alert {
            queue::add(&mut write, id, IncidentEvent::Opened).await?;
        }
        write.commit().await?;
        Ok(Some(id))
    }

    /// Closes at `at` the incident `id`, which was opened by hand. Who was told that it opened is told that it closed.
    pub async fn close_incident(&self, id: i64, at: i64) -> Result<ClosedByHand, sqlx::Error> {
        let mut write = self.write().await?;
        // The clock may have been set back since it opened.
        let closed = sqlx::query(
            "UPDATE incident SET closed_at = max(opened_at, ?) WHERE id = ? AND by_hand AND closed_at IS NULL",
        )
        .bind(at)
        .bind(id)
        .execute(&mut *write)
        .await?
        .rows_affected();
        if closed == 0 {
            return Ok(ClosedByHand::No);
        }
        let alerted = queue::add(&mut write, id, IncidentEvent::Closed).await? > 0;
        write.commit().await?;
        Ok(ClosedByHand::Yes { alerted })
    }

    /// Changes what the public page calls the incident `id`, and whether it shows it; `false` when it is gone.
    pub async fn change_incident(&self, id: i64, title: &str, public: bool) -> Result<bool, sqlx::Error> {
        let changed = sqlx::query("UPDATE incident SET title = ?, public = ? WHERE id = ?")
            .bind(title)
            .bind(public)
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(changed.rows_affected() == 1)
    }

    /// Adds a note to the incident `incident_id`; `false` when the incident is gone.
    pub async fn add_incident_note(&self, incident_id: i64, text: &str, at: i64) -> Result<bool, sqlx::Error> {
        let added = sqlx::query(
            "INSERT INTO incident_note (incident_id, written_at, text) SELECT id, ?, ? FROM incident WHERE id = ?",
        )
        .bind(at)
        .bind(text)
        .bind(incident_id)
        .execute(self.pool())
        .await?;
        Ok(added.rows_affected() == 1)
    }

    /// Changes the text of the note `id` of the incident `incident_id`; `false` when it is gone.
    pub async fn change_incident_note(&self, incident_id: i64, id: i64, text: &str) -> Result<bool, sqlx::Error> {
        let changed = sqlx::query("UPDATE incident_note SET text = ? WHERE id = ? AND incident_id = ?")
            .bind(text)
            .bind(id)
            .bind(incident_id)
            .execute(self.pool())
            .await?;
        Ok(changed.rows_affected() == 1)
    }

    /// Deletes the note `id` of the incident `incident_id`, if it is still there.
    pub async fn delete_incident_note(&self, incident_id: i64, id: i64) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM incident_note WHERE id = ? AND incident_id = ?")
            .bind(id)
            .bind(incident_id)
            .execute(self.pool())
            .await?;
        Ok(())
    }
}
