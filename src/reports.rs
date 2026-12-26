//! Monitors that report by themselves: the secret address a job calls when it is done. Issue #18.
//!
//! The scheduler takes such a monitor when its report is late, and records a failure without asking anything.

use crate::checks::CheckResult;
use crate::monitor::Monitor;
use crate::now;
use crate::store::Store;

/// A new secret for the address a job calls, for a monitor about to be added.
pub fn new_key() -> String {
    let mut key = [0; 16];
    getrandom::fill(&mut key).expect("the system gives random bytes");
    key.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The failure to record when the report of `monitor`, which is due, is late, and plans when the next one is: `None`
/// when it is not late, as after its settings changed.
pub async fn late(store: &Store, monitor: &Monitor) -> Result<Option<CheckResult>, sqlx::Error> {
    let now = now();
    let interval = i64::from(monitor.interval_s) * 1000;
    let limit = i64::from(monitor.timeout_s) * 1000;
    let mut write = store.write().await?;
    let planned: Option<i64> = sqlx::query_scalar("SELECT next_check_at FROM monitor_state WHERE monitor_id = ?")
        .bind(monitor.id)
        .fetch_optional(&mut *write)
        .await?;
    let Some(planned) = planned else {
        return Ok(None);
    };
    let late = planned > 0 && planned <= now;
    sqlx::query("UPDATE monitor_state SET next_check_at = ? WHERE monitor_id = ?")
        .bind(if late { now + interval } else { now + interval + limit })
        .bind(monitor.id)
        .execute(&mut *write)
        .await?;
    write.commit().await?;
    Ok(late.then(|| CheckResult::down(now, "No report came in time.")))
}
