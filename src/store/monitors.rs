//! The monitors' settings (issue #8), and which are due (issue #5).

use crate::monitor::Monitor;
use crate::store::Store;

impl Store {
    /// The settings of the monitor `id`.
    pub async fn monitor(&self, id: i64) -> Result<Option<Monitor>, sqlx::Error> {
        sqlx::query_as("SELECT * FROM monitor WHERE id = ?")
            .bind(id)
            .fetch_optional(self.pool())
            .await
    }

    /// Adds `monitor`, whose id is not looked at, with its state; gives its id.
    pub async fn add_monitor(&self, monitor: &Monitor) -> Result<i64, sqlx::Error> {
        let mut write = self.write().await?;
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO monitor (name, kind, address, interval_s, timeout_s, paused, failures_to_open, method, statuses,
                 contains, redirects, cert_days, expected_ip, report_key, public, public_name, public_group)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             RETURNING id",
        )
        .bind(&monitor.name)
        .bind(monitor.kind)
        .bind(&monitor.address)
        .bind(monitor.interval_s)
        .bind(monitor.timeout_s)
        .bind(monitor.paused)
        .bind(monitor.failures_to_open)
        .bind(&monitor.method)
        .bind(&monitor.statuses)
        .bind(&monitor.contains)
        .bind(monitor.redirects)
        .bind(monitor.cert_days)
        .bind(&monitor.expected_ip)
        .bind(&monitor.report_key)
        .bind(monitor.public)
        .bind(&monitor.public_name)
        .bind(&monitor.public_group)
        .fetch_one(&mut *write)
        .await?;
        sqlx::query("INSERT INTO monitor_state (monitor_id) VALUES (?)")
            .bind(id)
            .execute(&mut *write)
            .await?;
        write.commit().await?;
        Ok(id)
    }
}
