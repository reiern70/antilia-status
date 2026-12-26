//! The DNS check. Issue #2.

use crate::checks::CheckResult;
use crate::monitor::Monitor;

/// Checks `monitor`. The caller bounds its time.
pub async fn check(_monitor: &Monitor, checked_at: i64) -> CheckResult {
    CheckResult::down(checked_at, "This kind of check is not written yet.")
}
