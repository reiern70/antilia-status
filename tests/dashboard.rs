//! The dashboard shows every monitor, and a push renders again no more than what changed.

mod common;

use std::collections::BTreeSet;

use antilia_status::bell::{CHANGED, Changes};
use antilia_status::monitor::Kind;
use antilia_status::now;
use bails::push::{Audience, Push};
use common::{Site, monitor};

/// Keeps a check of the monitor `id` as the last one, and in the summary of its hour.
async fn checked(site: &Site, id: i64, up: bool, millis: Option<u32>) {
    let at = now();
    let pool = site.store.pool();
    sqlx::query("INSERT INTO check_result (monitor_id, checked_at, up, millis) VALUES (?, ?, ?, ?)")
        .bind(id)
        .bind(at)
        .bind(up)
        .bind(millis)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE monitor_state SET checked_at = ?2, up = ?3, millis = ?4,
             failures_in_row = CASE WHEN ?3 THEN 0 ELSE failures_in_row + 1 END
         WHERE monitor_id = ?1",
    )
    .bind(id)
    .bind(at)
    .bind(up)
    .bind(millis)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO summary (monitor_id, span, start_at, checks, failures, maintenance, timed, millis_sum)
         VALUES (?1, 'hour', ?2, 1, ?3, 0, 0, 0)
         ON CONFLICT DO UPDATE SET checks = checks + 1, failures = failures + ?3",
    )
    .bind(id)
    .bind(at - at % 3_600_000)
    .bind(!up)
    .execute(pool)
    .await
    .unwrap();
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
    site.tester
        .app()
        .pusher()
        .send(Audience::topic(CHANGED.as_str().to_owned()), push);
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
    checked(&site, shop, true, Some(120)).await;

    site.tester.get("/admin").await;
    site.tester
        .assert_text("board:totals", "1 up, 1 waiting")
        .assert_text(&row(shop, "state"), "Up")
        .assert_text(&row(shop, "millis"), "120 ms")
        .assert_text(&row(shop, "uptime"), "100 % in 24 h")
        .assert_text(&row(shop, "address"), "https://shop.example/health?…")
        .assert_attribute(&row(shop, "bars"), "aria-label", "The last check, 0 failed")
        .assert_attribute(&row(shop, "open"), "href", &format!("/admin/monitors/{shop}"))
        .assert_text(&row(blog, "state"), "Waiting")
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
        checked(&site, id, true, Some(120)).await;
    }
    site.tester.get("/admin").await;
    site.tester.connect().await;

    checked(&site, shop, false, None).await;
    // A monitor the page does not have is left out: what a push says comes back through the browser.
    tell(&site, &[shop, 9_999, -1], false);
    site.tester.receive().await;
    assert_eq!(site.tester.ajax_answer().unwrap().updates.len(), 2);
    site.tester
        .assert_updated("board:totals")
        .assert_updated(&format!("board:list:rows:{shop}:row"))
        .assert_text("board:totals", "1 failing, 1 up")
        .assert_text(&row(shop, "state"), "Failing")
        .assert_text(&row(shop, "uptime"), "50.00 % in 24 h")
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
        .assert_text(&row(shop, "name"), "Shop");

    // The page still hears of what comes after.
    checked(&site, shop, true, Some(80)).await;
    tell(&site, &[shop], false);
    site.tester.receive().await;
    site.tester.assert_text(&row(shop, "millis"), "80 ms");
}

#[tokio::test]
async fn the_bars_have_the_newest_results_of_each_monitor_the_oldest_first() {
    let site = Site::new().await;
    let shop = add(&site, "Shop").await;
    let blog = add(&site, "Blog").await;
    for (id, at) in [(shop, 3), (shop, 1), (blog, 9), (shop, 2)] {
        sqlx::query("INSERT INTO check_result (monitor_id, checked_at, up) VALUES (?, ?, 1)")
            .bind(id)
            .bind(at)
            .execute(site.store.pool())
            .await
            .unwrap();
    }
    let points = site.store.last_points(2).await.unwrap();
    let times = |id| points[&id].iter().map(|point| point.checked_at).collect::<Vec<_>>();
    assert_eq!(times(shop), [2, 3]);
    assert_eq!(times(blog), [9]);
}
