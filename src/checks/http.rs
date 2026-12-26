//! The HTTP check. Issue #1.

use crate::checks::CheckResult;
use crate::checks::reach::Policy;
use crate::monitor::Monitor;

/// Checks `monitor`. The caller bounds its time.
pub async fn check(_policy: &Policy, _monitor: &Monitor, checked_at: i64) -> CheckResult {
    CheckResult::down(checked_at, "This kind of check is not written yet.")
}
