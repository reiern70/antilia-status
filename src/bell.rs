//! What the parts of the program tell each other: that something changed, or is due. Issue #5.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use bails::push::TopicOf;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::store::Recorded;

/// What the pages that show monitors and incidents subscribe to.
pub const CHANGED: TopicOf<Changes> = TopicOf::new("changed");

/// What changed since the pages were last told, so that a page renders no more than that again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    /// The monitors with a new result.
    pub monitors: BTreeSet<i64>,
    /// Whether anything else did, as a monitor's settings, an incident or a maintenance: load it all again.
    pub all: bool,
}

/// Wakes the background tasks. Clones wake the same tasks; a ring while nobody waits is kept, once.
#[derive(Clone, Debug, Default)]
pub struct Bell(Arc<Bells>);

#[derive(Debug, Default)]
struct Bells {
    due: Notify,
    alerts: Notify,
    changed: Notify,
    changes: Mutex<Changes>,
}

impl Bell {
    /// A monitor was added, changed, paused or deleted: the scheduler looks again, and the pages are told.
    pub fn monitors_changed(&self) {
        self.0.due.notify_one();
        self.changed();
    }

    /// An incident or a maintenance changed: the pages are told.
    pub fn changed(&self) {
        self.tell(|changes| changes.all = true);
    }

    /// The monitor `id` has a new result: the pages are told.
    pub fn result_of(&self, id: i64) {
        self.tell(|changes| {
            changes.monitors.insert(id);
        });
    }

    /// A result of the monitor `id` was recorded, or not: the pages are told, and whoever sends the alerts when it
    /// opened or closed an incident.
    pub fn recorded(&self, id: i64, recorded: Recorded) {
        let Recorded::Kept(event) = recorded else {
            return;
        };
        self.result_of(id);
        if event.is_some() {
            self.changed();
            self.alerts_waiting();
        }
    }

    fn tell(&self, change: impl FnOnce(&mut Changes)) {
        change(&mut self.0.changes.lock().unwrap_or_else(PoisonError::into_inner));
        self.0.changed.notify_one();
    }

    /// There are alerts to send.
    pub fn alerts_waiting(&self) {
        self.0.alerts.notify_one();
    }

    /// Waits until a monitor may be due.
    pub async fn wait_for_monitors(&self) {
        self.0.due.notified().await;
    }

    /// Waits until there is something to tell the pages, and takes it.
    pub async fn wait_for_changes(&self) -> Changes {
        self.0.changed.notified().await;
        std::mem::take(&mut *self.0.changes.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Waits until there are alerts to send.
    pub async fn wait_for_alerts(&self) {
        self.0.alerts.notified().await;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::timeout;

    use super::*;
    use crate::incidents::IncidentEvent;

    #[tokio::test]
    async fn a_result_tells_the_pages_and_an_incident_the_alerts_too() {
        let bell = Bell::default();
        bell.recorded(7, Recorded::Stale);
        bell.recorded(8, Recorded::Kept(None));
        let changes = bell.wait_for_changes().await;
        assert_eq!((changes.monitors, changes.all), ([8].into(), false));

        bell.recorded(9, Recorded::Kept(Some(IncidentEvent::Opened)));
        let changes = bell.wait_for_changes().await;
        assert_eq!((changes.monitors, changes.all), ([9].into(), true));
        assert!(timeout(Duration::from_secs(1), bell.wait_for_alerts()).await.is_ok());
    }
}
