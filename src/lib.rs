//! Antilia Status: watches sites and services, tells when one stops answering, and shows how they are.
//!
//! The [`scheduler`] takes the monitors that are due from the [`store`], has each [checked](checks), and records the
//! result. Recording it also opens and closes [`incidents`] and writes the [`alerts`] to send, all in one transaction.
//! The [`pages`] read the store, and the [`bell`] tells the open ones that something changed.

pub mod alerts;
pub mod bell;
pub mod blind;
pub mod chart;
pub mod checks;
pub mod config;
pub mod figures;
pub mod incidents;
pub mod login;
pub mod maintenance;
pub mod monitor;
pub mod pages;
pub mod plugins;
pub mod reports;
pub mod scheduler;
pub mod state;
pub mod store;

use antilia_widgets::{WidgetTextsExt, WidgetsExt};
use bails::form::FormTextsExt;
use bails::{App, AppBuilder, Texts};

use crate::bell::Bell;
use crate::checks::Checker;
use crate::login::{Login, Rule, Visit};
use crate::store::Store;

/// The time now, in milliseconds since the Unix epoch, as the database keeps every time.
pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The application over `store`, whose pages ring `bell` when they change something, and try a monitor or a webhook with
/// `checker` and its policy. The caller sets its mode.
pub fn app(store: Store, bell: Bell, checker: Checker) -> AppBuilder {
    let texts = Texts::builder()
        .form_texts(&["en"])
        .widget_texts(&["en"])
        .add("en", include_str!("pages/texts.ftl"))
        .default_language("en")
        .build()
        .expect("the texts read");
    App::builder()
        .widgets()
        .websockets()
        .mount::<pages::status::StatusPage>("/")
        .mount::<pages::sign_in::SignInPage>("/sign-in")
        .mount::<pages::account::AccountPage>("/admin/account")
        .mount::<pages::dashboard::DashboardPage>("/admin")
        .mount::<pages::monitors::MonitorsPage>("/admin/monitors")
        .mount::<pages::monitor_form::MonitorFormPage>("/admin/monitors/edit")
        .mount::<pages::monitor::MonitorPage>("/admin/monitors/{id}")
        .mount::<pages::incidents::IncidentsPage>("/admin/incidents")
        .mount::<pages::incident::IncidentPage>("/admin/incidents/{id}")
        .mount::<pages::maintenance::MaintenancePage>("/admin/maintenance")
        .mount::<pages::alerts::AlertsPage>("/admin/alerts")
        .mount_resource::<pages::favicon::Favicon>(pages::favicon::PATH)
        .mount_resource::<reports::ReportAddress>("/report/{key}")
        .mount::<pages::webhooks::WebhooksPage>("/admin/alerts/webhooks")
        .mount::<pages::webhooks::WebhookFormPage>("/admin/alerts/webhooks/edit")
        .extension(store)
        .extension(bell)
        .extension(pages::status::Kept::default())
        .extension(Login::default())
        .session::<Visit>()
        .access_rule(Rule)
        .sign_in_page::<pages::sign_in::SignInPage>(())
        .extension(checker)
        .texts(texts)
}
