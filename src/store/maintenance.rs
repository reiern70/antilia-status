//! The planned maintenances. Issue #17.

use crate::maintenance::PublicMaintenance;
use crate::store::Store;

impl Store {
    /// Stands in for the query of issue #17.
    pub async fn public_maintenances(&self, _now: i64, _until: i64) -> Result<Vec<PublicMaintenance>, sqlx::Error> {
        Ok(Vec::new())
    }
}
