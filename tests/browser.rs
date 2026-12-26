//! The main paths in a real browser, at a computer's width and at a phone's.
//!
//! They need Chrome or Chromium, on the `PATH` or at the path in `CHROME`, so the plain `cargo test` leaves them out:
//! `cargo test --test browser -- --ignored`. An error of a page, as what its Content Security Policy refuses, fails
//! its test.

mod chrome;
mod common;

use chrome::{COMPUTER, Chrome, PHONE};
use common::Site;

/// The pages that open in an empty database, each with its heading.
const PAGES: [(&str, &str); 9] = [
    ("/", "Status"),
    ("/sign-in", "Sign in"),
    ("/admin", "Dashboard"),
    ("/admin/monitors", "Monitors"),
    ("/admin/monitors/edit", "Monitor"),
    ("/admin/incidents", "Incidents"),
    ("/admin/maintenance", "Maintenance"),
    ("/admin/alerts", "Alerts"),
    ("/admin/account", "Account"),
];

/// The links of an administrator's navigation, in their order.
const NAVIGATION: [(&str, &str); 6] = [
    ("Dashboard", "/admin"),
    ("Monitors", "/admin/monitors"),
    ("Incidents", "/admin/incidents"),
    ("Maintenance", "/admin/maintenance"),
    ("Alerts", "/admin/alerts"),
    ("Account", "/admin/account"),
];

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Chrome or Chromium"]
async fn every_page_fits_its_window() {
    let site = Site::new().await;
    let chrome = Chrome::on(site.tester.app().clone()).await;
    for window in [COMPUTER, PHONE] {
        chrome.resize(window).await;
        for (path, heading) in PAGES {
            chrome.open(path).await;
            let found: String = chrome.eval("document.querySelector('h1').textContent.trim()").await;
            assert_eq!(found, heading, "{path}");
            assert_eq!(chrome.eval::<i64>("innerWidth").await, window.0, "{path}");
            chrome.assert_fits().await;
        }
    }
    chrome.close().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Chrome or Chromium"]
async fn the_navigation_leads_to_each_page() {
    let site = Site::new().await;
    let chrome = Chrome::on(site.tester.app().clone()).await;
    for window in [COMPUTER, PHONE] {
        chrome.resize(window).await;
        chrome.open("/").await;
        chrome.open("/admin").await;
        for (index, (name, path)) in NAVIGATION.into_iter().enumerate() {
            let link = format!("nav a:nth-of-type({})", index + 1);
            let found: String = chrome
                .eval(&format!("document.querySelector('{link}').textContent.trim()"))
                .await;
            assert_eq!(found, name);
            chrome.click(&link).await;
            chrome
                .wait_for(&format!(
                    "location.pathname === '{path}' && document.readyState === 'complete' \
                     && document.querySelector('h1').textContent.trim() === '{name}'"
                ))
                .await;
        }
    }
    chrome.close().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Chrome or Chromium"]
async fn an_error_of_a_page_is_seen() {
    let site = Site::new().await;
    let mut chrome = Chrome::on(site.tester.app().clone()).await;
    chrome.open("/").await;
    assert_eq!(chrome.errors().await, Vec::<String>::new());
    let _: bool = chrome
        .eval(
            "(() => {
                const script = document.createElement('script');
                script.textContent = 'refused = true';
                document.head.append(script);
                return true;
            })()",
        )
        .await;
    let errors = chrome.errors().await;
    assert!(
        errors.iter().any(|error| error.contains("Content Security Policy")),
        "{errors:?}"
    );
    chrome.close().await;
}
