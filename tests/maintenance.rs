//! Planned maintenance: planned, changed and deleted on its page, and asked by the checks and the public page.

mod common;

use std::collections::BTreeSet;

use antilia_status::maintenance::{Maintenance, PublicMaintenance, Repeats, end_of, monitors_in};
use antilia_status::monitor::{Kind, Monitor};
use antilia_status::now;
use antilia_status::scheduler;
use antilia_status::store::Store;
use chrono::{DateTime, NaiveDateTime};
use common::{Site, monitor, store};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

fn clock(at: i64) -> NaiveDateTime {
    DateTime::from_timestamp_millis(at).unwrap().naive_utc()
}

/// A maintenance from `start` to `end`, in milliseconds.
fn plan(title: &str, start: i64, end: i64, repeats: Repeats) -> Maintenance {
    Maintenance::plan(title, clock(start), clock(end), repeats, "UTC").unwrap()
}

async fn add_monitor(store: &Store, name: &str) -> i64 {
    let monitor = monitor(name, Kind::Http, "https://private.example");
    store.add_monitor(&monitor).await.unwrap()
}

async fn on(store: &Store, monitor: i64, at: i64) -> bool {
    let mut read = store.pool().acquire().await.unwrap();
    let on = end_of(&mut read, monitor, at).await.unwrap().is_some();
    assert_eq!(monitors_in(&mut read, at).await.unwrap().contains(&monitor), on);
    on
}

#[tokio::test]
async fn a_monitor_is_in_maintenance_during_its_periods_alone() {
    let (store, _folder) = store().await;
    let shop = add_monitor(&store, "Shop").await;
    let blog = add_monitor(&store, "Blog").await;
    let start = 1_800_000_000_000;
    let daily = plan("Backup", start, start + HOUR, Repeats::Daily);
    let id = store.save_maintenance(&daily, &[shop]).await.unwrap().unwrap();

    assert!(!on(&store, shop, start - 1).await);
    assert!(on(&store, shop, start).await);
    assert!(!on(&store, shop, start + HOUR).await);
    assert!(on(&store, shop, start + 100 * DAY).await);
    assert!(!on(&store, blog, start).await);

    // Changed to one period, of the other monitor.
    let once = Maintenance {
        id,
        ..plan("Move", start, start + HOUR, Repeats::Never)
    };
    assert_eq!(store.save_maintenance(&once, &[blog]).await.unwrap(), Some(id));
    assert!(!on(&store, shop, start).await);
    assert!(on(&store, blog, start).await);
    assert!(!on(&store, blog, start + DAY).await);

    store.delete_maintenance(id).await.unwrap();
    assert!(!on(&store, blog, start).await);
    assert_eq!(store.save_maintenance(&once, &[blog]).await.unwrap(), None);
    assert!(store.maintenances().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_monitor_deleted_meanwhile_is_left_out() {
    let (store, _folder) = store().await;
    let shop = add_monitor(&store, "Shop").await;
    let start = 1_800_000_000_000;
    let once = plan("Move", start, start + HOUR, Repeats::Never);
    store.save_maintenance(&once, &[shop, shop, 99]).await.unwrap().unwrap();
    let kept = store.maintenances().await.unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        kept[0].monitors.iter().map(|monitor| monitor.id).collect::<Vec<_>>(),
        [shop]
    );
}

#[tokio::test]
async fn the_public_page_is_given_public_monitors_and_near_periods() {
    let (store, _folder) = store().await;
    let private = add_monitor(&store, "Secret database").await;
    let shown = |name: &str, public_name: &str| Monitor {
        public: true,
        public_name: public_name.into(),
        ..monitor(name, Kind::Http, "https://private.example")
    };
    let shop = store.add_monitor(&shown("shop-eu-1", "Shop")).await.unwrap();
    let blog = store.add_monitor(&shown("Blog", "")).await.unwrap();

    let at = 1_800_000_000_000;
    let until = at + 7 * DAY;
    for (maintenance, monitors) in [
        (plan("Next", at + DAY, at + DAY + HOUR, Repeats::Never), vec![shop]),
        (
            plan("On", at - 10 * DAY - HOUR, at - 10 * DAY + HOUR, Repeats::Daily),
            vec![private, shop, blog],
        ),
        (plan("Private", at, at + HOUR, Repeats::Never), vec![private]),
        (plan("Over", at - HOUR, at, Repeats::Never), vec![shop]),
        (plan("Far", until, until + HOUR, Repeats::Never), vec![shop]),
        (
            plan("Far again", at - 2 * DAY, at - 2 * DAY + HOUR, Repeats::Monthly),
            vec![shop],
        ),
    ] {
        store.save_maintenance(&maintenance, &monitors).await.unwrap().unwrap();
    }

    let public = |title: &str, starts_at, ends_at, monitors: &[&str]| PublicMaintenance {
        title: title.into(),
        starts_at,
        ends_at,
        zone: "UTC".into(),
        monitors: monitors.iter().map(|&name| name.to_owned()).collect(),
    };
    assert_eq!(
        store.public_maintenances(at, until).await.unwrap(),
        [
            public("On", at - HOUR, at + HOUR, &["Blog", "Shop"]),
            public("Next", at + DAY, at + DAY + HOUR, &["Shop"]),
        ]
    );
    // One that is on is given whatever `until` is.
    assert_eq!(store.public_maintenances(at, at).await.unwrap().len(), 1);
}

#[tokio::test]
async fn an_administrator_plans_changes_and_deletes_one() {
    let mut site = Site::new().await;
    let shop = add_monitor(&site.store, "Shop <b>").await.to_string();
    let blog = add_monitor(&site.store, "Blog").await.to_string();
    let tester = &mut site.tester;
    tester.get("/admin/maintenance").await;
    tester
        .assert_contains("Nothing is planned.")
        .assert_invisible("form:cancel");

    tester.form("form").submit_with("save").await;
    tester.assert_feedback(
        "form:messages",
        &[
            "Title is required.",
            "Starts is required.",
            "Ends is required.",
            "Monitors is required.",
        ],
    );

    tester
        .form("form")
        .fill("title", "<i>Backup</i>")
        .fill("starts", "2090-07-03T02:00")
        .fill("ends", "2090-07-03T01:00")
        .fill("zone", "Europe/Madrid")
        .select("repeats", "Each day")
        .select_many("monitors", &[&shop])
        .submit_with("save")
        .await;
    tester
        .assert_feedback("form:messages", &["It ends after it starts."])
        .assert_value("form:title", "<i>Backup</i>");
    assert!(site.store.maintenances().await.unwrap().is_empty());

    tester
        .form("form")
        .fill("title", "<i>Backup</i>")
        .fill("starts", "2090-07-03T02:00")
        .fill("ends", "2090-07-03T04:00")
        .fill("zone", "Europe/Madrid")
        .select("repeats", "Each day")
        .select_many("monitors", &[&shop])
        .submit_with("save")
        .await;
    tester
        .assert_updated("list")
        .assert_contains("” was saved.")
        .assert_feedback("form:messages", &[])
        .assert_text("list:rows:1:title", "<i>Backup</i>")
        .assert_not_contains("<i>Backup")
        .assert_text("list:rows:1:state", "Next")
        .assert_text("list:rows:1:when", "Mon 3 Jul 2090, 02:00 – 04:00 (Europe/Madrid)")
        .assert_text("list:rows:1:repeats", "Each day")
        .assert_text("list:rows:1:monitors", "Shop <b>")
        .assert_value("form:title", "");

    tester.click("list:rows:1:change").await;
    tester
        .assert_updated("form")
        .assert_value("form:title", "<i>Backup</i>")
        .assert_value("form:starts", "2090-07-03T02:00")
        .assert_value("form:zone", "Europe/Madrid");
    tester
        .form("form")
        .fill("title", "Move")
        .select_many("monitors", &[&blog])
        .submit_with("save")
        .await;
    tester
        .assert_text("list:rows:1:title", "Move")
        .assert_text("list:rows:1:monitors", "Blog");
    assert_eq!(site.store.maintenances().await.unwrap().len(), 1);

    tester.click("list:rows:1:delete").await;
    tester.assert_text("question:dialog:title", "Delete “Move”?");
    tester.click("question:dialog:no").await;
    assert_eq!(site.store.maintenances().await.unwrap().len(), 1);
    tester.click("list:rows:1:delete").await;
    tester.click("question:dialog:yes").await;
    tester.assert_contains("Nothing is planned.");
    assert!(site.store.maintenances().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_zone_that_is_none_is_refused() {
    let mut site = Site::new().await;
    let shop = add_monitor(&site.store, "Shop").await.to_string();
    site.tester.get("/admin/maintenance").await;
    site.tester.assert_value("form:zone", "UTC");
    for zone in ["", "Europe/Atlantis"] {
        site.tester
            .form("form")
            .fill("title", "Backup")
            .fill("starts", "2090-07-03T02:00")
            .fill("ends", "2090-07-03T04:00")
            .fill("zone", zone)
            .select_many("monitors", &[&shop])
            .submit_with("save")
            .await;
        assert!(site.store.maintenances().await.unwrap().is_empty(), "{zone}");
    }
}

#[tokio::test]
async fn the_form_works_without_javascript() {
    let mut site = Site::new().await;
    let shop = add_monitor(&site.store, "Shop").await.to_string();
    site.tester.set_javascript(false);
    site.tester.get("/admin/maintenance").await;
    site.tester
        .form("form")
        .fill("title", "Backup")
        .fill("starts", "2090-07-03T02:00")
        .fill("ends", "2090-07-03T04:00")
        .select_many("monitors", &[&shop])
        .submit_with("save")
        .await;
    site.tester.assert_text("list:rows:1:title", "Backup");
}

#[tokio::test]
async fn the_list_has_first_what_is_on_and_last_what_is_over() {
    let mut site = Site::new().await;
    let shop = add_monitor(&site.store, "Shop").await;
    let at = now();
    for maintenance in [
        plan("Over", at - 2 * HOUR, at - HOUR, Repeats::Never),
        plan("Later", at + 3 * DAY, at + 3 * DAY + HOUR, Repeats::Never),
        plan("On", at - HOUR, at + HOUR, Repeats::Weekly),
        plan("Sooner", at + DAY, at + DAY + HOUR, Repeats::Never),
    ] {
        site.store
            .save_maintenance(&maintenance, &[shop])
            .await
            .unwrap()
            .unwrap();
    }
    site.tester.get("/admin/maintenance").await;
    site.tester
        .assert_text("list:rows:3:state", "On now")
        .assert_attribute("list:rows:3:state", "class", "planned")
        .assert_text("list:rows:1:state", "Over");
    let html = site.tester.html();
    let places: Vec<usize> = ["On", "Sooner", "Later", "Over"]
        .iter()
        .map(|title| html.find(&format!(">{title}</h2>")).unwrap())
        .collect();
    assert!(places.is_sorted(), "{places:?}");
}

#[tokio::test]
async fn the_next_begin_or_end_is_known() {
    let (store, _folder) = store().await;
    let start = 1_800_000_000_000;
    assert_eq!(store.maintenances_on(start).await.unwrap(), (BTreeSet::new(), None));
    let daily = plan("Backup", start, start + HOUR, Repeats::Daily);
    let daily = store.save_maintenance(&daily, &[]).await.unwrap().unwrap();
    let once = plan("Move", start + HOUR / 2, start + 2 * HOUR, Repeats::Never);
    let once = store.save_maintenance(&once, &[]).await.unwrap().unwrap();
    for (at, on, next) in [
        (start - 5, vec![], start),
        (start, vec![daily], start + HOUR / 2),
        (start + HOUR / 2, vec![daily, once], start + HOUR),
        (start + HOUR, vec![once], start + 2 * HOUR),
        (start + 2 * HOUR, vec![], start + DAY),
    ] {
        let expected = (BTreeSet::from_iter(on), Some(next));
        assert_eq!(store.maintenances_on(at).await.unwrap(), expected);
    }
}

#[tokio::test]
async fn an_open_list_follows_what_begins_and_ends() {
    let mut site = Site::new().await;
    let shop = add_monitor(&site.store, "Shop").await;
    let once = Maintenance {
        starts_at: now() + 1_500,
        ends_at: now() + 3_000,
        ..plan("Move", now(), now() + HOUR, Repeats::Never)
    };
    let id = site.store.save_maintenance(&once, &[shop]).await.unwrap().unwrap();
    tokio::spawn(scheduler::follow_maintenance(site.store.clone(), site.bell.clone()));
    tokio::spawn(scheduler::tell_pages(site.tester.app().pusher(), site.bell.clone()));
    site.tester.get("/admin/maintenance").await;
    site.tester.assert_text(&format!("list:rows:{id}:state"), "Next");
    site.tester.connect().await;

    for state in ["On now", "Over"] {
        site.tester.receive().await;
        site.tester
            .assert_updated("list")
            .assert_not_updated("form")
            .assert_text(&format!("list:rows:{id}:state"), state);
    }
}
