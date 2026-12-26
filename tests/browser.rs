//! The main paths in a real browser, at a computer's width and at a phone's.
//!
//! They need Chrome or Chromium, on the `PATH` or at the path in `CHROME`, so the plain `cargo test` leaves them out:
//! `cargo test --test browser -- --ignored`. An error of a page, as what its Content Security Policy refuses, fails
//! its test.

mod chrome;
mod common;

use antilia_status::alerts::ChannelKind;
use antilia_status::bell::Bell;
use antilia_status::checks::reach::Policy;
use antilia_status::checks::{CheckResult, Checker};
use antilia_status::maintenance::{Maintenance, Repeats};
use antilia_status::monitor::Monitor;
use antilia_status::store::incidents::NewIncident;
use antilia_status::{now, scheduler};
use bails::Mode;
use chrome::{COMPUTER, Chrome, PHONE, Tab, Window, by_path};
use common::{NAME, PASSWORD, Site, monitor, store};
use tokio::net::TcpListener;
use tokio::task::JoinSet;

/// The links of an administrator's navigation, in their order.
const NAVIGATION: [(&str, &str); 6] = [
    ("Dashboard", "/admin"),
    ("Monitors", "/admin/monitors"),
    ("Incidents", "/admin/incidents"),
    ("Maintenance", "/admin/maintenance"),
    ("Alerts", "/admin/alerts"),
    ("Account", "/admin/account"),
];

/// Signs the administrator in at `/sign-in`, which the tab shows.
async fn sign_in(tab: &Tab, password: &str) {
    tab.fill(&by_path("sign-in:name"), NAME).await;
    tab.fill(&by_path("sign-in:password"), password).await;
    tab.click(&by_path("sign-in:send")).await;
}

/// The day after tomorrow at `time`, as a field of a date and time has it.
fn soon(time: &str) -> String {
    let day = chrono::Utc::now().date_naive() + chrono::Days::new(2);
    format!("{day}T{time}")
}

/// From the first start to the public page, as one administrator does it, with the checks running.
async fn from_the_setup_to_the_public_page(window: Window) {
    let (store, _folder) = store().await;
    let code = store.new_setup_code().await.unwrap().unwrap();
    let bell = Bell::default();
    let checker = Checker {
        policy: Policy::allowing("127.0.0.1").unwrap(),
        ..Checker::default()
    };
    let app = antilia_status::app(store.clone(), bell.clone(), checker.clone())
        .mode(Mode::Development)
        .build();
    let mut tasks = JoinSet::new();
    tasks.spawn(scheduler::check_monitors(store, checker, bell.clone()));
    tasks.spawn(scheduler::tell_pages(app.pusher(), bell));
    let shop = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = shop.local_addr().unwrap().to_string();

    let chrome = Chrome::on(app).await;
    let dashboard = chrome.tab(window).await;

    // The first administrator, who is sent to sign in and then to where they were going.
    dashboard.open("/admin").await;
    dashboard.wait_for_page("/sign-in", "Create the administrator").await;
    for (field, text) in [
        ("code", code.as_str()),
        ("name", NAME),
        ("password", PASSWORD),
        ("repeat", PASSWORD),
    ] {
        dashboard.fill(&by_path(&format!("setup:{field}")), text).await;
    }
    dashboard.assert_fits().await;
    dashboard.click(&by_path("setup:send")).await;
    dashboard.wait_for_page("/admin", "Dashboard").await;
    dashboard
        .wait_for_text(&by_path("board:empty"), "Nothing is watched yet")
        .await;
    // Gone when the page is loaded again.
    let _: bool = dashboard.eval("window.sameDocument = true").await;

    // A monitor, added in another tab.
    let tab = chrome.tab(window).await;
    tab.open("/admin/monitors").await;
    tab.click(&by_path("add")).await;
    tab.wait_for_page("/admin/monitors/edit", "New monitor: web address")
        .await;
    tab.click(&by_path("kinds:kind:tcp:open")).await;
    tab.wait_for_page("/admin/monitors/edit", "New monitor: port").await;
    tab.fill(&by_path("form:name"), "Shop").await;
    tab.fill(&by_path("form:settings:address:value"), &address).await;
    tab.click(&by_path("form:public")).await;
    tab.click(&by_path("form:save")).await;
    tab.wait_for_page("/admin/monitors", "Monitors").await;
    tab.wait_for_text(&by_path("notifications"), "Shop was added.").await;

    // The dashboard shows it and its first check by itself.
    dashboard.wait_for_text(&by_path("board:list"), "Shop").await;
    dashboard.wait_for_text(&by_path("board:totals"), "1 up").await;
    assert!(dashboard.eval::<bool>("window.sameDocument === true").await);
    dashboard.assert_fits().await;

    // Paused and resumed in its row, which shows it by itself.
    let _: bool = tab.eval("window.sameDocument = true").await;
    let rows = by_path("list:some:table");
    tab.click(&format!("{rows} [data-dt-action=pause]")).await;
    tab.wait_for_text(&rows, "Paused").await;
    tab.wait_for_text(&by_path("notifications"), "Shop is paused.").await;
    tab.click(&format!("{rows} [data-dt-action=resume]")).await;
    tab.wait_for_text(&by_path("notifications"), "Shop is checked again.")
        .await;
    tab.wait_for_text(&rows, "Up").await;
    assert!(tab.eval::<bool>("window.sameDocument === true").await);
    tab.assert_fits().await;

    // A maintenance of it.
    tab.open("/admin/maintenance").await;
    tab.fill(&by_path("form:title"), "New disks").await;
    tab.choose(&by_path("form:starts"), &soon("02:00")).await;
    tab.choose(&by_path("form:ends"), &soon("04:00")).await;
    let zone = ".maintenance-zone";
    tab.click(&format!("{zone} .antilia-chip-remove")).await;
    tab.fill(&format!("{zone} [role=combobox]"), "new york").await;
    tab.click("[role=option]").await;
    tab.wait_for_text(zone, "America/New_York").await;
    tab.click(&format!("{} input", by_path("form:monitors"))).await;
    tab.click(&by_path("form:save")).await;
    tab.wait_for_text(&by_path("list"), "New disks").await;
    tab.wait_for_text(&by_path("list"), "02:00 – 04:00 (America/New_York)")
        .await;

    // On a phone the notification lies over the top of the page, where the title may be.
    tab.wait_for_text(&by_path("notifications"), "“New disks” was saved.")
        .await;
    tab.click(".antilia-notification-close").await;
    tab.wait_for("document.querySelector('.antilia-notification-close') === null")
        .await;

    // Another, deleted once the question in the dialog is answered.
    tab.fill(&by_path("form:title"), "A mistake").await;
    tab.choose(&by_path("form:starts"), &soon("05:00")).await;
    tab.choose(&by_path("form:ends"), &soon("06:00")).await;
    tab.click(&format!("{} input", by_path("form:monitors"))).await;
    tab.click(&by_path("form:save")).await;
    tab.wait_for_text(&by_path("notifications"), "“A mistake” was saved.")
        .await;
    tab.click(&by_path("list:rows:2:delete")).await;
    tab.wait_for_text(&by_path("question:dialog"), "Delete “A mistake”?")
        .await;
    tab.assert_fits().await;
    tab.click(&by_path("question:dialog:yes")).await;
    tab.wait_for_text(&by_path("notifications"), "“A mistake” was deleted.")
        .await;

    // Out, and in again, but not with another password.
    tab.open("/admin/account").await;
    tab.click(&by_path("sign-out:form:send")).await;
    tab.wait_for_page("/sign-in", "Sign in").await;

    // The public page, of which nobody signed in is told no more than was chosen.
    tab.open("/").await;
    let public: String = tab.eval("document.body.innerText").await;
    for shown in ["All services are up.", "Shop", "New disks"] {
        assert!(public.contains(shown), "{shown}: {public}");
    }
    let source: String = tab.eval("document.documentElement.outerHTML").await;
    assert!(!source.contains(&address), "{source}");
    tab.assert_fits().await;

    tab.open("/admin/monitors").await;
    tab.wait_for_page("/sign-in", "Sign in").await;
    sign_in(&tab, "not the password").await;
    tab.wait_for_text(&by_path("sign-in:messages"), "The user name or the password is wrong.")
        .await;
    tab.open("/admin/monitors").await;
    tab.wait_for_page("/sign-in", "Sign in").await;
    sign_in(&tab, PASSWORD).await;
    tab.wait_for_page("/admin/monitors", "Monitors").await;

    chrome.close([dashboard, tab]).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Chrome or Chromium"]
async fn from_the_setup_to_the_public_page_on_a_computer() {
    from_the_setup_to_the_public_page(COMPUTER).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Chrome or Chromium"]
async fn from_the_setup_to_the_public_page_on_a_phone() {
    from_the_setup_to_the_public_page(PHONE).await;
}

/// A text without a place to break it.
fn long(letters: usize) -> String {
    "W".repeat(letters)
}

/// Fills `site` with one of everything, each as long as it may be, and gives its pages.
async fn full(site: &Site) -> Vec<String> {
    let store = &site.store;
    let wide = Monitor {
        public: true,
        public_group: long(80),
        failures_to_open: 1,
        ..monitor(&long(80), "http", &format!("https://shop.example/{}", long(200)))
    };
    let shop = store.add_monitor(&wide).await.unwrap();
    let watched = store.monitor(shop).await.unwrap().unwrap();
    for (minutes, result) in [
        (3, CheckResult::up(now() - 180_000, 12_345)),
        (2, CheckResult::down(now() - 120_000, long(200))),
    ] {
        store
            .record(&watched, &result)
            .await
            .unwrap_or_else(|error| panic!("the check {minutes} minutes ago: {error}"));
    }
    let job = Monitor {
        report_key: Some(long(43)),
        ..monitor("Backup", "report", "")
    };
    let job = store.add_monitor(&job).await.unwrap();
    let opened = NewIncident {
        title: long(100),
        public: true,
        note: format!("https://shop.example/{}", long(300)),
        ..NewIncident::default()
    };
    let incident = store.open_incident(&opened, now()).await.unwrap().unwrap();
    let starts = chrono::Utc::now().naive_utc() + chrono::Days::new(1);
    let planned = Maintenance::plan(
        &long(100),
        starts,
        starts + chrono::TimeDelta::hours(2),
        Repeats::Never,
        "America/Argentina/ComodRivadavia",
    )
    .unwrap();
    store.save_maintenance(&planned, &[shop]).await.unwrap();
    for (kind, target) in [
        (ChannelKind::Email, format!("{}@example.com", long(60))),
        (ChannelKind::Webhook, format!("https://example.com/{}", long(200))),
    ] {
        store
            .add_channel(kind, &long(80), &target, Some("0123456789abcdef"))
            .await
            .unwrap();
    }
    [
        "/",
        "/admin",
        "/admin/monitors",
        "/admin/monitors/edit",
        "/admin/monitors/edit?kind=dns",
        &format!("/admin/monitors/edit?id={shop}"),
        &format!("/admin/monitors/edit?id={job}"),
        &format!("/admin/monitors/{shop}"),
        &format!("/admin/monitors/{job}"),
        "/admin/incidents",
        &format!("/admin/incidents/{incident}"),
        "/admin/maintenance",
        "/admin/alerts",
        "/admin/alerts/webhooks",
        "/admin/alerts/webhooks/edit",
        "/admin/account",
    ]
    .map(str::to_owned)
    .to_vec()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Chrome or Chromium"]
async fn every_page_fits_its_window() {
    let site = Site::new().await;
    let chrome = Chrome::on(site.tester.app().clone()).await;
    let tab = chrome.tab(PHONE).await;
    tab.open("/sign-in").await;
    let mut wide = tab.too_wide().await;
    sign_in(&tab, PASSWORD).await;
    tab.wait_for_page("/admin", "Dashboard").await;
    let pages = full(&site).await;
    for window in [PHONE, COMPUTER] {
        tab.resize(window).await;
        for path in &pages {
            tab.open(path).await;
            assert_eq!(tab.eval::<String>("location.pathname + location.search").await, *path);
            assert_eq!(
                tab.eval::<i64>("document.documentElement.clientWidth").await,
                window.0,
                "{path}"
            );
            wide.append(&mut tab.too_wide().await);
        }
    }
    assert!(wide.is_empty(), "wider than the window: {wide:#?}");
    chrome.close([tab]).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Chrome or Chromium"]
async fn the_navigation_leads_to_each_page() {
    let site = Site::new().await;
    let chrome = Chrome::on(site.tester.app().clone()).await;
    let tab = chrome.tab(COMPUTER).await;
    tab.open("/sign-in").await;
    sign_in(&tab, PASSWORD).await;
    tab.wait_for_page("/admin", "Dashboard").await;
    for window in [COMPUTER, PHONE] {
        tab.resize(window).await;
        for (index, (name, path)) in NAVIGATION.into_iter().enumerate() {
            let link = format!("nav[aria-label=Main] a:nth-of-type({})", index + 1);
            tab.wait_for_text(&link, name).await;
            tab.click(&link).await;
            tab.wait_for_page(path, name).await;
        }
    }
    chrome.close([tab]).await;
}

/// The tests above rest on it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Chrome or Chromium"]
async fn an_error_of_a_page_is_seen() {
    let site = Site::new().await;
    let chrome = Chrome::on(site.tester.app().clone()).await;
    let mut tab = chrome.tab(COMPUTER).await;
    tab.open("/").await;
    assert_eq!(tab.errors().await, Vec::<String>::new());
    let _: bool = tab
        .eval(
            "(() => {
                const script = document.createElement('script');
                script.textContent = 'refused = true';
                document.head.append(script);
                return true;
            })()",
        )
        .await;
    let errors = tab.errors().await;
    assert!(
        errors.iter().any(|error| error.contains("Content Security Policy")),
        "{errors:?}"
    );
    chrome.close([tab]).await;
}
