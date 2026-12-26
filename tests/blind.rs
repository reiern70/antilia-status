//! Who is told that a monitor cannot be checked, and when.

mod common;

use antilia_status::alerts::{ChannelKind, Subject};
use antilia_status::checks::CheckResult;
use antilia_status::incidents::IncidentEvent::{self, Closed, Opened};
use antilia_status::maintenance::{Maintenance, Repeats};
use antilia_status::monitor::Monitor;
use antilia_status::now;
use antilia_status::pages::alerts::AlertsPage;
use antilia_status::store::{Recorded, Store};
use common::{Site, monitor};

const REASON: &str = "The plugin “ping” is not there.";

/// Adds the monitor «Shop», of which it is told after two checks, and an address to tell.
async fn shop(store: &Store) -> Monitor {
    store
        .add_channel(ChannelKind::Email, "Ana", "ana@example.com", None)
        .await
        .unwrap();
    let shop = Monitor {
        failures_to_open: 2,
        public: true,
        ..monitor("Shop", "http", "https://shop.example")
    };
    let id = store.add_monitor(&shop).await.unwrap();
    store.monitor(id).await.unwrap().unwrap()
}

async fn blind(store: &Store, shop: &Monitor) -> Option<IncidentEvent> {
    match store.cannot_check(shop, REASON, now() + 60_000).await.unwrap() {
        Recorded::Kept(event) => event,
        Recorded::Stale => panic!("the monitor is as it was"),
    }
}

/// What is told, the oldest first.
async fn told(store: &Store) -> Vec<(bool, IncidentEvent)> {
    let mut all = store.last_deliveries(20).await.unwrap();
    all.reverse();
    all.iter().map(|one| (one.blind, one.event)).collect()
}

#[tokio::test]
async fn it_is_told_once_and_again_when_it_is_checked() {
    let mut site = Site::new().await;
    let store = site.store.clone();
    let shop = shop(&store).await;
    let events = [
        blind(&store, &shop).await,
        blind(&store, &shop).await,
        blind(&store, &shop).await,
    ];
    assert_eq!(events, [None, Some(Opened), None]);
    assert_eq!(told(&store).await, [(true, Opened)]);
    let incidents: i64 = sqlx::query_scalar("SELECT count(*) FROM incident")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(incidents, 0);

    let waiting = store.first_deliveries().await.unwrap().remove(0);
    let alert = store.alert(&waiting).await.unwrap().unwrap();
    assert_eq!(alert.monitor.as_deref(), Some("Shop"));
    assert_eq!(alert.subject.path(), format!("/admin/monitors/{}", shop.id));
    assert!(matches!(alert.subject, Subject::Blind(blind) if blind.reason == REASON));

    // A failure too says that it is checked. Its incident opens with the next one.
    let failed = CheckResult::down(now(), "No answer.");
    assert_eq!(
        store.record(&shop, &failed).await.unwrap(),
        Recorded::Kept(Some(Closed))
    );
    assert_eq!(told(&store).await, [(true, Opened), (true, Closed)]);
    // That it is checked again waits for that it was not.
    assert_eq!(store.first_deliveries().await.unwrap()[0].event, Opened);
    let failed = CheckResult::down(now(), "No answer.");
    assert_eq!(
        store.record(&shop, &failed).await.unwrap(),
        Recorded::Kept(Some(Opened))
    );

    site.tester.start::<AlertsPage>(()).await;
    site.tester
        .assert_contains("cannot be checked")
        .assert_contains("checked again");
    let mut visitor = site.visitor();
    visitor.get("/").await;
    visitor.assert_contains("Shop").assert_not_contains("plugin");
}

#[tokio::test]
async fn a_check_that_can_be_made_starts_the_count_again() {
    let site = Site::new().await;
    let store = &site.store;
    let shop = shop(store).await;
    assert_eq!(blind(store, &shop).await, None);
    let good = CheckResult::up(now(), 5);
    assert_eq!(store.record(&shop, &good).await.unwrap(), Recorded::Kept(None));
    assert_eq!(blind(store, &shop).await, None);
    assert_eq!(told(store).await, []);
}

#[tokio::test]
async fn a_pause_ends_it_and_tells_nobody() {
    let site = Site::new().await;
    let store = &site.store;
    let shop = shop(store).await;
    for _ in 0..2 {
        blind(store, &shop).await;
    }
    store.pause_monitor(shop.id, true).await.unwrap();
    let given_up = store.last_deliveries(20).await.unwrap();
    assert_eq!(given_up.len(), 1);
    assert_eq!(given_up[0].last_error.as_deref(), Some("The monitor was paused."));
    assert!(store.first_deliveries().await.unwrap().is_empty());

    store.pause_monitor(shop.id, false).await.unwrap();
    let shop = store.monitor(shop.id).await.unwrap().unwrap();
    assert_eq!(blind(store, &shop).await, None);
    assert_eq!(blind(store, &shop).await, Some(Opened));
}

#[tokio::test]
async fn a_maintenance_does_not_count() {
    let site = Site::new().await;
    let store = &site.store;
    let shop = shop(store).await;
    let began = chrono::Utc::now().naive_utc() - chrono::TimeDelta::hours(1);
    let ends = began + chrono::TimeDelta::hours(2);
    let planned = Maintenance::plan("Disks", began, ends, Repeats::Never, "UTC").unwrap();
    store.save_maintenance(&planned, &[shop.id]).await.unwrap();
    for _ in 0..4 {
        assert_eq!(blind(store, &shop).await, None);
    }
    assert_eq!(told(store).await, []);
    let known = store.state(shop.id).await.unwrap().unwrap();
    assert_eq!(
        (known.cannot_check.as_deref(), known.cannot_check_in_row),
        (Some(REASON), 0)
    );
}
