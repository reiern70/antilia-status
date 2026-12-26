//! The alerts to send, kept in the database until they are sent. Issue #13 owns it, its loop too.

use sqlx::SqliteConnection;

use crate::bell::Bell;
use crate::checks::reach::Policy;
use crate::incidents::IncidentEvent;
use crate::store::Store;

/// Writes an alert of `event` for each enabled channel. `incidents::follow` calls it within its transaction.
pub async fn add(_write: &mut SqliteConnection, _incident_id: i64, _event: IncidentEvent) -> Result<(), sqlx::Error> {
    Ok(())
}

/// Sends the alerts that wait, and again those that failed, without end.
pub async fn send_alerts(_store: Store, _policy: Policy, bell: Bell) {
    loop {
        bell.wait_for_alerts().await;
    }
}
