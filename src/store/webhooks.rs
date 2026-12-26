//! What a webhook has besides the other channels. Issue #14.

use crate::store::Store;

impl Store {
    /// Changes the webhook `id`, which keeps its secret when there is no new one. `false` when it is gone, or another
    /// webhook has the address.
    pub async fn change_webhook(
        &self,
        id: i64,
        name: &str,
        target: &str,
        secret: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query(
            "UPDATE channel SET name = ?1, target = ?2, secret = coalesce(?3, secret)
             WHERE kind = 'webhook' AND id = ?4
                 AND NOT EXISTS (SELECT 1 FROM channel WHERE kind = 'webhook' AND target = ?2 AND id <> ?4)",
        )
        .bind(name)
        .bind(target)
        .bind(secret)
        .bind(id)
        .execute(self.pool())
        .await
        .map(|done| done.rows_affected() > 0)
    }
}
