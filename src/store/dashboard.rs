//! What the dashboard shows of every monitor, but for its history. Issue #9.

use crate::monitor::Monitor;
use crate::now;
use crate::state::State;
use crate::store::{MonitorState, Store};

/// A monitor with what is known of it now.
#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct Watched {
    #[sqlx(flatten)]
    pub monitor: Monitor,
    #[sqlx(flatten)]
    pub known: MonitorState,
    #[sqlx(skip)]
    pub state: State,
}

impl Store {
    /// Every monitor with its state, by name.
    pub async fn watched(&self) -> Result<Vec<Watched>, sqlx::Error> {
        let mut watched: Vec<Watched> = sqlx::query_as(
            "SELECT * FROM monitor JOIN monitor_state ON monitor_id = id ORDER BY name COLLATE NOCASE, id",
        )
        .fetch_all(self.pool())
        .await?;
        let states = self.states(None, now()).await?;
        for row in &mut watched {
            row.state = states.get(&row.monitor.id).copied().unwrap_or_default();
        }
        Ok(watched)
    }
}
