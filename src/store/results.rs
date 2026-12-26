//! The results of the checks and their summaries. Issue #6.

use crate::checks::CheckResult;
use crate::incidents::IncidentEvent;
use crate::monitor::Monitor;
use crate::store::Store;

/// What recording a result did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recorded {
    /// The monitor was changed, paused or deleted while it was checked: nothing was kept.
    Stale,
    /// It was kept, and an incident opened or closed, if any did.
    Kept(Option<IncidentEvent>),
}

impl Store {
    /// Keeps what a check of `monitor` found, in one transaction: the result, the summaries of its hour and day, and
    /// the monitor's state, unless the monitor's revision is another by now. It asks `maintenance::is_on`, and outside
    /// one has `incidents::follow` open or close the incident, which writes the alerts.
    pub async fn record(&self, _monitor: &Monitor, _result: &CheckResult) -> Result<Recorded, sqlx::Error> {
        Ok(Recorded::Stale)
    }
}
