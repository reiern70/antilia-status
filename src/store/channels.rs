//! The channels of the alerts and what waits to be sent. Issues #13 and #14.

use crate::alerts::email::MailServer;
use crate::alerts::{Alert, Channel, ChannelKind, Subject};
use crate::blind::Blind;
use crate::incidents::{Incident, IncidentEvent};
use crate::now;
use crate::store::Store;

/// The most channels of a kind.
const MOST_CHANNELS: i64 = 100;

/// The names of the mail server's settings.
const MAIL_SERVER: &str = "mail_server";
const MAIL_PASSWORD: &str = "mail_password";

/// An alert to send.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Waiting {
    pub id: i64,
    pub channel_id: i64,
    /// What it tells of: one of the two.
    pub incident_id: Option<i64>,
    pub blind_id: Option<i64>,
    pub event: IncidentEvent,
    /// How many attempts began.
    pub attempts: i64,
    pub next_attempt_at: i64,
}

/// What became of an alert, for the administrator.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Delivery {
    pub id: i64,
    /// The channel's name.
    pub channel: String,
    /// The name of the monitor, or the title of an incident that is of none.
    pub about: String,
    /// Whether it tells that the monitor cannot be checked, or is again, and not of an incident.
    pub blind: bool,
    pub event: IncidentEvent,
    pub attempts: i64,
    pub next_attempt_at: Option<i64>,
    pub sent_at: Option<i64>,
    pub last_error: Option<String>,
}

impl Store {
    /// The channels of `kind`, by name.
    pub async fn channels(&self, kind: ChannelKind) -> Result<Vec<Channel>, sqlx::Error> {
        sqlx::query_as("SELECT * FROM channel WHERE kind = ? ORDER BY name COLLATE NOCASE, id")
            .bind(kind)
            .fetch_all(self.pool())
            .await
    }

    pub async fn channel(&self, id: i64) -> Result<Option<Channel>, sqlx::Error> {
        sqlx::query_as("SELECT * FROM channel WHERE id = ?")
            .bind(id)
            .fetch_optional(self.pool())
            .await
    }

    /// Adds a channel, turned on; `false` when `target` is one's of that kind already, or there are too many.
    pub async fn add_channel(
        &self,
        kind: ChannelKind,
        name: &str,
        target: &str,
        secret: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let added = sqlx::query(
            "INSERT INTO channel (kind, name, target, secret)
             SELECT ?1, ?2, ?3, ?4
             WHERE NOT EXISTS (SELECT 1 FROM channel WHERE kind = ?1 AND target = ?3 COLLATE NOCASE)
               AND (SELECT count(*) FROM channel WHERE kind = ?1) < ?5",
        )
        .bind(kind)
        .bind(name)
        .bind(target)
        .bind(secret)
        .bind(MOST_CHANNELS)
        .execute(self.pool())
        .await?;
        Ok(added.rows_affected() == 1)
    }

    /// Turns a channel on, or off, which gives up its alerts that wait: turned on again, it is not told old news.
    pub async fn turn_channel(&self, id: i64, enabled: bool) -> Result<(), sqlx::Error> {
        let mut write = self.write().await?;
        sqlx::query("UPDATE channel SET enabled = ? WHERE id = ?")
            .bind(enabled)
            .bind(id)
            .execute(&mut *write)
            .await?;
        if !enabled {
            sqlx::query(
                "UPDATE delivery SET next_attempt_at = NULL, last_error = 'The channel was turned off.'
                 WHERE channel_id = ? AND next_attempt_at IS NOT NULL",
            )
            .bind(id)
            .execute(&mut *write)
            .await?;
        }
        write.commit().await
    }

    /// Deletes a channel, and what became of its alerts.
    pub async fn delete_channel(&self, id: i64) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM channel WHERE id = ?")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// The mail server, with its password.
    pub async fn mail_server(&self) -> Result<Option<MailServer>, sqlx::Error> {
        let kept: Vec<(String, String)> = sqlx::query_as("SELECT name, value FROM setting WHERE name IN (?, ?)")
            .bind(MAIL_SERVER)
            .bind(MAIL_PASSWORD)
            .fetch_all(self.pool())
            .await?;
        let value = |name: &str| kept.iter().find(|(kept, _)| kept == name).map(|(_, value)| value);
        let Some(server) = value(MAIL_SERVER) else {
            return Ok(None);
        };
        let mut server: MailServer = serde_json::from_str(server).map_err(decode)?;
        server.password = match value(MAIL_PASSWORD) {
            Some(password) => Some(serde_json::from_str(password).map_err(decode)?),
            None => None,
        };
        Ok(Some(server))
    }

    /// Keeps the mail server, with its password or without one, and has the emails that wait tried again now.
    pub async fn set_mail_server(&self, server: &MailServer) -> Result<(), sqlx::Error> {
        let mut write = self.write().await?;
        sqlx::query("DELETE FROM setting WHERE name IN (?, ?)")
            .bind(MAIL_SERVER)
            .bind(MAIL_PASSWORD)
            .execute(&mut *write)
            .await?;
        let mut settings = vec![(MAIL_SERVER, serde_json::to_string(server).map_err(encode)?)];
        if let Some(password) = &server.password {
            settings.push((MAIL_PASSWORD, serde_json::to_string(password).map_err(encode)?));
        }
        for (name, value) in settings {
            sqlx::query("INSERT INTO setting (name, value) VALUES (?, ?)")
                .bind(name)
                .bind(value)
                .execute(&mut *write)
                .await?;
        }
        sqlx::query(
            "UPDATE delivery SET next_attempt_at = min(next_attempt_at, ?)
             WHERE next_attempt_at IS NOT NULL AND channel_id IN (SELECT id FROM channel WHERE kind = ?)",
        )
        .bind(now())
        .bind(ChannelKind::Email)
        .execute(&mut *write)
        .await?;
        write.commit().await
    }

    /// The alert each channel gets first, the most urgent first. That an incident closed waits for that it opened.
    pub async fn first_deliveries(&self) -> Result<Vec<Waiting>, sqlx::Error> {
        // SQLite takes the other columns from the row that has the minimum.
        sqlx::query_as(
            "SELECT d.id, d.channel_id, d.incident_id, d.blind_id, d.event, d.attempts,
                 min(d.next_attempt_at) AS next_attempt_at
             FROM delivery d JOIN channel c ON c.id = d.channel_id
             WHERE d.next_attempt_at IS NOT NULL AND c.enabled
               AND NOT (d.event = 'closed' AND EXISTS (
                   SELECT 1 FROM delivery o
                   WHERE o.channel_id = d.channel_id AND o.incident_id IS d.incident_id
                     AND o.blind_id IS d.blind_id AND o.event = 'opened'
                     AND o.next_attempt_at IS NOT NULL))
             GROUP BY d.channel_id
             ORDER BY next_attempt_at, d.id",
        )
        .fetch_all(self.pool())
        .await
    }

    /// Counts an attempt that begins, and when the next would; `false` when the alert waits no more.
    pub async fn count_attempt(&self, id: i64, next_attempt_at: i64) -> Result<bool, sqlx::Error> {
        let counted = sqlx::query(
            "UPDATE delivery SET attempts = attempts + 1, next_attempt_at = ?
             WHERE id = ? AND next_attempt_at IS NOT NULL",
        )
        .bind(next_attempt_at)
        .bind(id)
        .execute(self.pool())
        .await?;
        Ok(counted.rows_affected() == 1)
    }

    /// Records that an alert was sent.
    pub async fn delivery_sent(&self, id: i64, sent_at: i64) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE delivery SET sent_at = ?, next_attempt_at = NULL, last_error = NULL WHERE id = ?")
            .bind(sent_at)
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Records why an attempt failed, and whether it was the last.
    pub async fn delivery_failed(&self, id: i64, error: &str, last: bool) -> Result<(), sqlx::Error> {
        // One that waits no more was given up meanwhile, and keeps that reason.
        sqlx::query(
            "UPDATE delivery SET last_error = ?, next_attempt_at = CASE WHEN ? THEN NULL ELSE next_attempt_at END
             WHERE id = ? AND next_attempt_at IS NOT NULL",
        )
        .bind(error)
        .bind(last)
        .bind(id)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// What the alert `waiting` tells, without its link, which the queue adds. `None` when what it tells of is gone.
    pub async fn alert(&self, waiting: &Waiting) -> Result<Option<Alert>, sqlx::Error> {
        #[derive(sqlx::FromRow)]
        struct Told<T> {
            #[sqlx(flatten)]
            subject: T,
            monitor: Option<String>,
        }
        let told = if waiting.blind_id.is_some() {
            let told: Option<Told<Blind>> = sqlx::query_as(
                "SELECT b.*, m.name AS monitor FROM blind b JOIN monitor m ON m.id = b.monitor_id WHERE b.id = ?",
            )
            .bind(waiting.blind_id)
            .fetch_optional(self.pool())
            .await?;
            told.map(|told| (Subject::Blind(told.subject), told.monitor))
        } else {
            let told: Option<Told<Incident>> = sqlx::query_as(
                "SELECT i.*, m.name AS monitor
                 FROM incident i LEFT JOIN monitor m ON m.id = i.monitor_id WHERE i.id = ?",
            )
            .bind(waiting.incident_id)
            .fetch_optional(self.pool())
            .await?;
            told.map(|told| (Subject::Incident(told.subject), told.monitor))
        };
        Ok(told.map(|(subject, monitor)| Alert {
            event: waiting.event,
            subject,
            monitor,
            test: false,
            link: None,
        }))
    }

    /// The last `limit` alerts, the newest first.
    pub async fn last_deliveries(&self, limit: u32) -> Result<Vec<Delivery>, sqlx::Error> {
        sqlx::query_as(
            "SELECT d.id, c.name AS channel, coalesce(m.name, i.title) AS about, d.blind_id IS NOT NULL AS blind,
                 d.event, d.attempts, d.next_attempt_at, d.sent_at, d.last_error
             FROM delivery d
             JOIN channel c ON c.id = d.channel_id
             LEFT JOIN incident i ON i.id = d.incident_id
             LEFT JOIN blind b ON b.id = d.blind_id
             LEFT JOIN monitor m ON m.id = coalesce(i.monitor_id, b.monitor_id)
             ORDER BY d.id DESC LIMIT ?",
        )
        .bind(limit)
        .fetch_all(self.pool())
        .await
    }
}

fn decode(error: serde_json::Error) -> sqlx::Error {
    sqlx::Error::Decode(error.into())
}

fn encode(error: serde_json::Error) -> sqlx::Error {
    sqlx::Error::Encode(error.into())
}
