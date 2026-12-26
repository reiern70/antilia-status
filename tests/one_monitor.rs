//! The page of one monitor: its figures, chart, incidents and results, and who may change them while it is open.

mod common;

use antilia_status::bell::{CHANGED, Changes};
use antilia_status::checks::CheckResult;
use antilia_status::monitor::{Kind, Monitor};
use antilia_status::now;
use antilia_status::pages::Id;
use antilia_status::pages::monitor::MonitorPage;
use antilia_status::store::Recorded;
use antilia_widgets::table::{ACTION_EVENT, NEXT_PAGE_ACTION, SORT_ACTION_PREFIX};
use bails::push::Push;
use bails_test::Tester;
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

/// The rows of the results that the page shows.
fn rows(tester: &Tester) -> Vec<String> {
    let html = tester.html();
    let rows = html.split(" data-key=\"").skip(1);
    rows.map(|row| row.split("</tr>").next().unwrap_or_default().to_owned())
        .collect()
}

/// Asks the table of the results for `action`, as a click does.
async fn act(tester: &mut Tester, action: &str) {
    tester
        .fire_with("live:some:table", ACTION_EVENT, &[("action", action)])
        .await;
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
        .assert_invisible("live:some")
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
        .assert_attribute(
            "live:chart",
            "aria-label",
            "Response times of the last 24 hours: 200 ms on average, 95 % within about 300 ms. 1 of 4 checks failed.",
        )
        .assert_contains("times-line")
        .assert_contains("Status 500 &lt;b")
        .assert_not_contains("Status 500 <b>")
        .assert_not_contains("secret");
    let rows = rows(&site.tester);
    assert!(rows[0].contains(">Failed<"), "{}", rows[0]);
    assert!(rows[1].contains(">200 ms<"), "{}", rows[1]);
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
            .assert_contains("Refused.")
            .assert_attribute(&format!("live:periods:{n}:choose"), "aria-current", "true")
            .assert_no_attribute("live:periods:0:choose", "aria-current");
    }
}

#[tokio::test]
async fn the_failures_are_shown_alone_and_older_results_on_the_next_pages() {
    let mut site = Site::new().await;
    let mut checks: Vec<_> = (1..=60).rev().map(|minutes| (minutes, Ok(10))).collect();
    checks[0].1 = Err("Refused.");
    checks[30].1 = Ok(9_000);
    let monitor = add(&site, "Shop", &checks).await;
    let tester = &mut site.tester;
    tester.start::<MonitorPage>(Id { id: monitor.id }).await;
    assert_eq!(rows(tester).len(), 25);
    for _ in 0..2 {
        act(tester, NEXT_PAGE_ACTION).await;
    }
    let last = rows(tester);
    assert_eq!(last.len(), 10);
    assert!(last[9].contains("Refused."), "{}", last[9]);

    let slowest = format!("{SORT_ACTION_PREFIX}response");
    act(tester, &slowest).await;
    act(tester, &slowest).await;
    assert!(rows(tester)[0].contains(">9 s<"), "{}", rows(tester)[0]);

    tester.click("live:only-failures").await;
    tester.assert_text("live:only-failures", "Show all the results");
    assert_eq!(rows(tester).len(), 1);
    tester.assert_contains("Refused.");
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
