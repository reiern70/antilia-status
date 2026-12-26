//! Alerts: who is told when an incident opens and closes, and when a monitor cannot be checked. Issues #13 and #14.

pub mod email;
pub mod queue;
pub mod webhook;

use serde::{Deserialize, Serialize};

use crate::blind::Blind;
use crate::incidents::{Incident, IncidentEvent};

/// How a channel is told.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(rename_all = "lowercase")]
pub enum ChannelKind {
    #[default]
    Email,
    Webhook,
}

/// Where alerts go. Its secret is never shown again, so it has no `Serialize`: a page's state is not the place for it.
#[derive(Clone, sqlx::FromRow)]
pub struct Channel {
    pub id: i64,
    pub kind: ChannelKind,
    pub name: String,
    /// An email address, or a URL.
    pub target: String,
    /// What signs a webhook's body.
    pub secret: Option<String>,
    pub enabled: bool,
}

/// What an alert tells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    /// Whether what it tells of began or ended.
    pub event: IncidentEvent,
    pub subject: Subject,
    /// The monitor's name, when it is of one.
    pub monitor: Option<String>,
    /// Whether an administrator asked for it, to try the channel: it is of no incident.
    pub test: bool,
    /// The administrator's page of it; `None` for a test.
    pub link: Option<String>,
}

/// What an alert tells of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subject {
    Incident(Incident),
    /// A monitor that cannot be checked.
    Blind(Blind),
}

impl Subject {
    /// The path of the administrator's page of it.
    pub fn path(&self) -> String {
        match self {
            Self::Incident(incident) => format!("/admin/incidents/{}", incident.id),
            Self::Blind(blind) => format!("/admin/monitors/{}", blind.monitor_id),
        }
    }
}
