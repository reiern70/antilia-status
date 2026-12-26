//! The dashboard shows every monitor, and a push renders again no more than what changed.

mod common;

use std::collections::BTreeSet;
use std::time::Instant;

use antilia_status::bell::{CHANGED, Changes};
use antilia_status::checks::CheckResult;
use antilia_status::monitor::Kind;
use antilia_status::now;
use antilia_status::store::Recorded;
use bails::push::Push;
use common::{Site, monitor};
use http::StatusCode;

/// Records a check of the monitor `id`, which took `millis`, or failed without them.
async fn checked(site: &Site, id: i64, millis: Option<u32>) {
    let monitor = site.store.monitor(id).await.unwrap().unwrap();
    let result = match millis {
        Some(millis) => CheckResult::up(now(), millis),
        None => CheckResult::down(now(), "The reason is for its own page."),
    };
    let recorded = site.store.record(&monitor, &result).await.unwrap();
    assert!(matches!(recorded, Recorded::Kept(_)));
}

async fn add(site: &Site, name: &str) -> i64 {
    let monitor = monitor(name, Kind::Http, "https://shop.example/health?token=secret");
    site.store.add_monitor(&monitor).await.unwrap()
}

fn tell(site: &Site, monitors: &[i64], all: bool) {
    let changes = Changes {
        monitors: BTreeSet::from_iter(monitors.iter().copied()),
        all,
    };
    let push = Push::new().fire_of(CHANGED, &changes).unwrap();
    site.tester.app().pusher().send(CHANGED, push);
}

fn row(id: i64, field: &str) -> String {
    format!("board:list:rows:{id}:row:{field}")
}

#[tokio::test]
async fn without_monitors_it_says_so() {
    let mut site = Site::new().await;
    site.tester.get("/admin").await;
    site.tester
        .assert_visible("board:empty")
        .assert_invisible("board:list")
        .assert_invisible("board:totals");
}

#[tokio::test]
async fn it_shows_each_monitor_escaped_and_without_the_query_of_its_address() {
    let mut site = Site::new().await;
    let shop = add(&site, "Shop <b>& co</b>").await;
    let blog = add(&site, "Blog").await;
    checked(&site, shop, Some(120)).await;

    site.tester.get("/admin").await;
    site.tester
        .assert_text("board:totals", "1 up, 1 not checked yet")
        .assert_text(&row(shop, "state"), "Up")
        .assert_text(&row(shop, "millis"), "120 ms")
        .assert_text(&row(shop, "uptime"), "100 % in 24 h")
        .assert_text(&row(shop, "address"), "https://shop.example/health?…")
        .assert_attribute(&row(shop, "bars"), "aria-label", "The last check, 0 failed")
        .assert_attribute(&row(shop, "open"), "href", &format!("/admin/monitors/{shop}"))
        .assert_text(&row(blog, "state"), "Not checked yet")
        .assert_text(&row(blog, "millis"), "–")
        .assert_text(&row(blog, "uptime"), "–")
        .assert_contains("Shop &lt;b&gt;")
        .assert_not_contains("<b>& co")
        .assert_not_contains("secret");
}

#[tokio::test]
async fn a_push_renders_the_monitors_with_a_new_result_alone() {
    let mut site = Site::new().await;
    let shop = add(&site, "Shop").await;
    let blog = add(&site, "Blog").await;
    for id in [shop, blog] {
        checked(&site, id, Some(120)).await;
    }
    site.tester.get("/admin").await;
    site.tester.connect().await;

    checked(&site, shop, None).await;
    // A monitor the page does not have is left out: what a push says comes back through the browser.
    tell(&site, &[shop, 9_999, -1], false);
    site.tester.receive().await;
    site.tester.assert_status(StatusCode::OK);
    assert_eq!(site.tester.ajax_answer().unwrap().updates.len(), 2);
    site.tester
        .assert_updated("board:totals")
        .assert_updated(&format!("board:list:rows:{shop}:row"))
        .assert_text("board:totals", "1 failing, 1 up")
        .assert_text(&row(shop, "state"), "Failing")
        .assert_text(&row(shop, "uptime"), "50.00 % in 24 h")
        .assert_not_contains("The reason is")
        .assert_text(&row(blog, "state"), "Up");

    tell(&site, &[9_999], false);
    site.tester.receive().await;
    assert!(site.tester.ajax_answer().unwrap().updates.is_empty());
}

#[tokio::test]
async fn a_push_of_another_change_renders_the_whole_list() {
    let mut site = Site::new().await;
    site.tester.get("/admin").await;
    site.tester.connect().await;

    let shop = add(&site, "Shop").await;
    tell(&site, &[], true);
    site.tester.receive().await;
    site.tester
        .assert_updated("board")
        .assert_invisible("board:empty")
        .assert_text(&row(shop, "open:name"), "Shop");

    // The page still hears of what comes after.
    checked(&site, shop, Some(80)).await;
    tell(&site, &[shop], false);
    site.tester.receive().await;
    site.tester.assert_text(&row(shop, "millis"), "80 ms");
}

#[tokio::test]
#[ignore = "measures; run it with --release --nocapture"]
async fn a_push_with_200_monitors() {
    let mut site = Site::new().await;
    let mut ids = Vec::new();
    for n in 0..200 {
        ids.push(add(&site, &format!("Monitor {n}")).await);
    }
    for _ in 0..40 {
        for id in &ids {
            checked(&site, *id, Some(120)).await;
        }
    }
    site.tester.get("/admin").await;
    println!("the page: {} bytes", site.tester.html().len());
    site.tester.connect().await;
    for changed in [1, 10, 200] {
        tell(&site, &ids[..changed], false);
        let start = Instant::now();
        site.tester.receive().await;
        let took = start.elapsed();
        let updates = &site.tester.ajax_answer().unwrap().updates;
        assert_eq!(updates.len(), changed + 1);
        let bytes: usize = updates.iter().map(|update| update.html.len()).sum();
        println!("{changed} changed: {took:?} with the tester's own work, {bytes} bytes");
    }
}

/// Its 24 hours are those of the page of the monitor: 24 whole ones before the one that runs.
#[tokio::test]
async fn the_last_day_is_that_of_the_page_of_the_monitor() {
    let mut site = Site::new().await;
    let shop = add(&site, "Shop").await;
    let monitor = site.store.monitor(shop).await.unwrap().unwrap();
    let first = antilia_status::figures::last_day(now());
    for (at, up) in [(first - 1, false), (first, false), (now(), true)] {
        let result = if up {
            CheckResult::up(at, 20)
        } else {
            CheckResult::down(at, "Refused.")
        };
        site.store.record(&monitor, &result).await.unwrap();
    }
    site.tester.get("/admin").await;
    site.tester.assert_text(&row(shop, "uptime"), "50.00 % in 24 h");
    site.tester.get(&format!("/admin/monitors/{shop}")).await;
    site.tester.assert_text("live:uptime", "50.00 %");
}
