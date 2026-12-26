//! Antilia Status: watches sites and services, and shows how they are.

pub mod check;
pub mod monitor;
pub mod net;
pub mod pages;
pub mod scheduler;
pub mod store;

use bails::form::FormTextsExt;
use bails::{App, AppBuilder, Texts};

use crate::pages::{DashboardPage, MonitorPage};
use crate::scheduler::Bell;
use crate::store::Store;

/// The application over `store`, which rings `bell` when a page changed a monitor.
pub fn app(store: Store, bell: Bell) -> AppBuilder {
    let texts = Texts::builder()
        .form_texts(&["en"])
        .default_language("en")
        .build()
        .expect("the texts read");
    App::builder()
        .mount::<DashboardPage>("/")
        .mount::<MonitorPage>("/monitor")
        .extension(store)
        .extension(bell)
        .texts(texts)
}
