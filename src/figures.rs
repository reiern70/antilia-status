//! The figures of a monitor, calculated without the database: uptime, response times, the state of each day. Issue #7.
//!
//! Only checks count: while a monitor was paused, or the program did not run, there were none, and those made during
//! planned maintenance are left out.

/// The results of a period: an hour, a day, or several added up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, sqlx::FromRow)]
pub struct Summary {
    pub start_at: i64,
    /// All the checks.
    pub checks: i64,
    /// The checks that failed outside maintenance.
    pub failures: i64,
    /// All the checks made during maintenance.
    pub maintenance: i64,
    /// The checks that went well and were timed, the sum of their times, and their 95th percentile.
    pub timed: i64,
    pub millis_sum: i64,
    pub millis_p95: Option<i64>,
}

/// How a day was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DayState {
    /// Nothing was checked.
    NoData,
    /// Every check went well.
    Good,
    /// Some failed.
    Partial,
    /// Most failed.
    Bad,
    /// There was only planned maintenance.
    Maintenance,
}
