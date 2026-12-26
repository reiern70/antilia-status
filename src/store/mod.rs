//! The database: one SQLite file. Each area adds its queries to [`Store`] in a file of its own.
//!
//! A transaction that writes begins with [`Store::write`], so that it waits its turn at the start and never fails in
//! the middle because another one wrote meanwhile.

mod channels;
mod dashboard;
pub mod incidents;
mod maintenance;
mod monitors;
pub mod public;
mod reports;
mod results;
mod states;
mod steps;
mod users;
mod webhooks;

pub use channels::{Delivery, Waiting};
pub use maintenance::{MaintainedMonitor, PlannedMaintenance};

pub use dashboard::Watched;

use std::path::Path;
use std::time::Duration;

use sqlx::sqlite::{Sqlite, SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{SqlitePool, Transaction};

pub use monitors::{Listed, Planned};
pub use results::{Keep, MonitorState, Recorded, ResultOrder, Span, StoredResult, Wanted, remove_old_history};

/// The database. Clones share its connections.
#[derive(Clone, Debug)]
pub struct Store {
    pool: SqlitePool,
    stamps: users::Stamps,
}

impl Store {
    /// Opens the file at `path`, which is made when there is none, and brings its tables up to date.
    pub async fn open(path: &Path) -> Result<Self, sqlx::Error> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await?;
        sqlx::migrate!().run(&pool).await?;
        let stamps = users::Stamps::read(&pool).await?;
        Ok(Self { pool, stamps })
    }

    /// The connections, for a query that only reads, or a single one that writes.
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Begins a transaction that writes. Dropped before its `commit`, it is rolled back.
    pub async fn write(&self) -> Result<Transaction<'static, Sqlite>, sqlx::Error> {
        self.pool.begin_with("BEGIN IMMEDIATE").await
    }
}
