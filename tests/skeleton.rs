//! Every page opens, and the database keeps a monitor as it was given.

mod common;

use antilia_status::monitor::{Kind, Monitor};
use common::{Site, monitor, store};
use http::StatusCode;

#[tokio::test]
async fn every_page_opens() {
    let mut site = Site::new().await;
    for (url, title) in [
        ("/", "Status"),
        ("/sign-in", "Sign in"),
        ("/admin", "Dashboard"),
        ("/admin/monitors", "Monitors"),
        ("/admin/monitors/edit", "Monitor"),
        ("/admin/monitors/edit?kind=tcp", "Monitor"),
        ("/admin/monitors/1", "Monitor"),
        ("/admin/incidents", "Incidents"),
        ("/admin/incidents/1", "Incident"),
        ("/admin/maintenance", "Maintenance"),
        ("/admin/alerts", "Alerts"),
        ("/admin/account", "Account"),
    ] {
        site.tester.get(url).await;
        site.tester
            .assert_status(StatusCode::OK)
            .assert_contains(&format!("<h1>{title}</h1>"));
        // The browser takes the first title, so a layout has none.
        assert_eq!(site.tester.html().matches("<title>").count(), 1, "{url}");
    }
}

#[tokio::test]
async fn a_monitor_is_kept_as_it_was_given() {
    let (store, _folder) = store().await;
    let given = Monitor {
        report_key: Some("key".into()),
        public: true,
        ..monitor("Shop", Kind::Http, "https://shop.example")
    };
    let id = store.add_monitor(&given).await.unwrap();
    let kept = store.monitor(id).await.unwrap().unwrap();
    assert_eq!(
        kept,
        Monitor {
            id,
            revision: 1,
            ..given
        }
    );
}
