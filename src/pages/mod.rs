//! The pages. `base.html` has the head and the style sheet; `admin.html`, which extends it, the navigation of the pages
//! of an administrator, below `/admin`; and `public.html` what is around the page anyone may see.

pub mod account;
pub mod alerts;
pub mod dashboard;
pub mod favicon;
pub mod incident;
pub mod incidents;
pub mod maintenance;
pub mod monitor;
pub mod monitor_form;
pub mod monitors;
pub mod question;
pub mod rows;
pub mod sign_in;
pub mod status;
pub mod webhooks;

use antilia_widgets::Notifications;
use bails::{Component, Error, ErrorKind, PageLink, Result, template};
use serde::{Deserialize, Serialize};

use crate::checks::Checker;
use crate::plugins::Plugins;
use crate::store::Store;

/// What is around an administrator's page: the navigation, and the notifications, which tell what was done. What a form
/// refuses it says itself.
#[template("admin.html")]
pub struct AdminLayout;

/// The components of [`AdminLayout`], for a page whose components read an `S`.
pub fn admin_layout<S: Send + Sync + 'static>() -> AdminLayout<
    impl Component<S>,
    impl Component<S>,
    impl Component<S>,
    impl Component<S>,
    impl Component<S>,
    impl Component<S>,
    impl Component<S>,
> {
    AdminLayout {
        nav_dashboard: PageLink::to::<dashboard::DashboardPage>(|_: &S| ()),
        nav_monitors: PageLink::to::<monitors::MonitorsPage>(|_: &S| ()),
        nav_incidents: PageLink::to::<incidents::IncidentsPage>(|_: &S| ()),
        nav_maintenance: PageLink::to::<maintenance::MaintenancePage>(|_: &S| ()),
        nav_alerts: PageLink::to::<alerts::AlertsPage>(|_: &S| ()),
        nav_account: PageLink::to::<account::AccountPage>(|_: &S| ()),
        notifications: Notifications::new(),
    }
}

/// The parameters of a page of one thing, `/admin/monitors/7`.
#[derive(Serialize, Deserialize)]
pub struct Id {
    pub id: i64,
}

/// The store a page or a handler finds with `cx.extension()`.
pub fn store(found: Option<&Store>) -> Result<Store> {
    found
        .cloned()
        .ok_or_else(|| Error::new(ErrorKind::Internal, "the application has no store"))
}

/// The plugins of the checker a page or a handler finds with `cx.extension()`.
pub fn plugins(found: Option<&Checker>) -> Result<Plugins> {
    found
        .map(|checker| checker.plugins.clone())
        .ok_or_else(|| Error::new(ErrorKind::Internal, "the application has no checker"))
}

/// The error page of a failed query.
pub fn database(error: sqlx::Error) -> Error {
    Error::internal("the database failed", error)
}

/// A time of the database for people, `2026-12-26 14:05 UTC`.
pub fn time(at: i64) -> String {
    chrono::DateTime::from_timestamp_millis(at)
        .map(|time| time.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_time_is_written_in_utc() {
        assert_eq!(super::time(1_798_293_900_000), "2026-12-26 14:05 UTC");
    }
}
