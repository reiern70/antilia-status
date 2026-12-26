//! The page of one monitor: its figures, chart, incidents and results, and who may change them while it is open.

mod common;

use antilia_status::bell::{CHANGED, Changes};
use antilia_status::checks::CheckResult;
use antilia_status::monitor::{Kind, Monitor};
use antilia_status::now;
use antilia_status::pages::Id;
use antilia_status::pages::monitor::MonitorPage;
use antilia_status::store::Recorded;
use bails::push::Push;
use common::{Site, monitor};
use http::StatusCode;

const MINUTE: i64 = 60_000;

/// Adds a monitor named `name`, checked at the `minutes` ago, each with the time it took or why it failed.
async fn add(site: &Site, name: &str, checks: &[(i64, Result<u32, &str>)]) -> Monitor {
    let id = site
        .store
        .add_monitor(&monitor(name, Kind::Http, "https://shop.example/health?key=secret"))
        .await
        .unwrap();
    let monitor = site.store.monitor(id).await.unwrap().unwrap();
    let now = now();
    for (minutes, found) in checks {
        let at = now - minutes * MINUTE;
        let result = match found {
            Ok(millis) => CheckResult::up(at, *millis),
            Err(reason) => CheckResult::down(at, *reason),
        };
        assert!(matches!(
            site.store.record(&monitor, &result).await.unwrap(),
            Recorded::Kept(_)
        ));
    }
    monitor
}

#[tokio::test]
async fn a_monitor_nobody_added_is_not_found() {
    let mut site = Site::new().await;
    site.tester.get("/admin/monitors/7").await;
    site.tester.assert_status(StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_new_monitor_has_no_figures() {
    let mut site = Site::new().await;
    let monitor = add(&site, "Shop", &[]).await;
    site.tester.start::<MonitorPage>(Id { id: monitor.id }).await;
    site.tester
        .assert_status(StatusCode::OK)
        .assert_text("live:state", "Not checked yet")
        .assert_text("live:uptime", "–")
        .assert_text("live:average", "–")
        .assert_text("live:no-results", "Nothing was checked in this time.")
        .assert_visible("live:no-incidents")
        .assert_invisible("live:table")
        .assert_invisible("live:more")
        .assert_not_contains("times-line");
}

#[tokio::test]
async fn the_page_shows_the_figures_and_the_results_with_their_reasons() {
    let mut site = Site::new().await;
    let monitor = add(
        &site,
        "Shop",
        &[(30, Ok(100)), (20, Ok(300)), (10, Ok(200)), (0, Err("Status 500 <b>"))],
    )
    .await;
    site.tester.start::<MonitorPage>(Id { id: monitor.id }).await;
    site.tester
        .assert_text("live:name", "Shop")
        .assert_text("live:state", "Failing")
        .assert_text("live:address", "https://shop.example/health?…")
        .assert_text("live:uptime", "75.00 %")
        .assert_text("live:average", "200 ms")
        .assert_text("live:p95", "300 ms")
        .assert_text("live:failed", "1 of 4")
        .assert_text("live:table:results:0:result", "Failed")
        .assert_text("live:table:results:0:reason", "Status 500 <b>")
        .assert_text("live:table:results:1:response", "200 ms")
        .assert_attribute(
            "live:chart",
            "aria-label",
            "Response times of the last 24 hours: 200 ms on average, 95 % within about 300 ms. 1 of 4 checks failed.",
        )
        .assert_contains("times-line")
        .assert_contains("Status 500 &lt;b")
        .assert_not_contains("Status 500 <b>")
        .assert_not_contains("secret");
}

#[tokio::test]
async fn the_period_is_chosen() {
    let mut site = Site::new().await;
    let monitor = add(&site, "Shop", &[(3 * 24 * 60, Err("Refused.")), (1, Ok(100))]).await;
    site.tester.start::<MonitorPage>(Id { id: monitor.id }).await;
    site.tester
        .assert_text("live:uptime", "100 %")
        .assert_attribute("live:periods:0:choose", "aria-current", "true");

    for n in 1..5 {
        site.tester.click(&format!("live:periods:{n}:choose")).await;
        site.tester
            .assert_text("live:uptime", "50.00 %")
            .assert_text("live:average", "100 ms")
            .assert_text("live:table:results:1:reason", "Refused.")
            .assert_attribute(&format!("live:periods:{n}:choose"), "aria-current", "true")
            .assert_no_attribute("live:periods:0:choose", "aria-current");
    }
}

#[tokio::test]
async fn the_failures_are_shown_alone_and_older_results_on_demand() {
    let mut site = Site::new().await;
    let mut checks: Vec<_> = (1..=60).rev().map(|minutes| (minutes, Ok(10))).collect();
    checks[0].1 = Err("Refused.");
    let monitor = add(&site, "Shop", &checks).await;
    site.tester.start::<MonitorPage>(Id { id: monitor.id }).await;
    assert!(site.tester.element("live:table:results:49").is_some());
    assert!(site.tester.element("live:table:results:50").is_none());

    site.tester.click("live:more").await;
    site.tester
        .assert_text("live:table:results:59:reason", "Refused.")
        .assert_invisible("live:more");

    site.tester.click("live:only-failures").await;
    site.tester
        .assert_text("live:only-failures", "Show all the results")
        .assert_text("live:table:results:0:reason", "Refused.");
    assert!(site.tester.element("live:table:results:1").is_none());
}

#[tokio::test]
async fn another_monitor_is_left_out() {
    let mut site = Site::new().await;
    add(&site, "Mail", &[(1, Err("Refused."))]).await;
    let shop = add(&site, "Shop", &[(1, Ok(10))]).await;
    site.tester.start::<MonitorPage>(Id { id: shop.id }).await;
    site.tester
        .assert_text("live:uptime", "100 %")
        .assert_not_contains("Refused.");
}

#[tokio::test]
async fn an_open_page_shows_a_new_result_of_its_monitor_alone() {
    let mut site = Site::new().await;
    let shop = add(&site, "Shop", &[(5, Ok(10))]).await;
    site.tester.start::<MonitorPage>(Id { id: shop.id }).await;
    site.tester.connect().await;
    let pusher = site.tester.app().pusher();
    let tell = |monitor: i64| {
        let changes = Changes {
            monitors: [monitor].into(),
            all: false,
        };
        pusher.send(CHANGED, Push::new().fire_of(CHANGED, &changes).unwrap())
    };

    let failed = CheckResult::down(now(), "Refused.");
    site.store.record(&shop, &failed).await.unwrap();
    tell(shop.id + 1);
    site.tester.receive().await;
    site.tester.assert_not_updated("live");

    tell(shop.id);
    site.tester.receive().await;
    site.tester
        .assert_updated("live")
        .assert_text("live:state", "Failing")
        .assert_text(
            "live:last",
            &format!(
                "Last checked {}: Refused.",
                antilia_status::pages::time(failed.checked_at)
            ),
        );
}
