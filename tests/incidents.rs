//! The checks open an incident after enough failures in a row, and close it when the service answers.

mod common;

use antilia_status::alerts::ChannelKind;
use antilia_status::checks::CheckResult;
use antilia_status::incidents::{Incident, IncidentEvent, follow, monitor_paused};
use antilia_status::maintenance::{Maintenance, Repeats};
use antilia_status::monitor::{Kind, Monitor};
use antilia_status::store::{Recorded, Store};
use common::{monitor, store};

const MINUTE: i64 = 60_000;

/// Adds a monitor whose incident opens at the third failure.
async fn shop(store: &Store) -> Monitor {
    let given = Monitor {
        failures_to_open: 3,
        public: true,
        public_name: "The shop".into(),
        ..monitor("shop-eu-1", Kind::Http, "https://10.0.0.7/health?token=secret")
    };
    let id = store.add_monitor(&given).await.unwrap();
    store.monitor(id).await.unwrap().unwrap()
}

/// Follows one result, as `Store::record` does.
async fn see(store: &Store, monitor: &Monitor, result: CheckResult, failures: u32) -> Option<IncidentEvent> {
    let mut write = store.write().await.unwrap();
    let event = follow(&mut write, monitor, &result, failures).await.unwrap();
    write.commit().await.unwrap();
    event
}

async fn down(store: &Store, monitor: &Monitor, at: i64, failures: u32) -> Option<IncidentEvent> {
    see(store, monitor, CheckResult::down(at, "10.0.0.7 refused"), failures).await
}

async fn up(store: &Store, monitor: &Monitor, at: i64) -> Option<IncidentEvent> {
    see(store, monitor, CheckResult::up(at, 20), 0).await
}

async fn incidents(store: &Store) -> Vec<Incident> {
    sqlx::query_as("SELECT * FROM incident ORDER BY id")
        .fetch_all(store.pool())
        .await
        .unwrap()
}

/// Opens an incident of `monitor` by hand.
async fn open_by_hand(store: &Store, monitor: &Monitor) {
    sqlx::query("INSERT INTO incident (monitor_id, title, by_hand, opened_at) VALUES (?, 'By hand', 1, 50)")
        .bind(monitor.id)
        .execute(store.pool())
        .await
        .unwrap();
}

#[tokio::test]
async fn it_opens_at_the_last_failure_needed_and_closes_at_the_first_answer() {
    let (store, _folder) = store().await;
    let shop = shop(&store).await;
    assert_eq!(up(&store, &shop, 50).await, None);
    assert_eq!(down(&store, &shop, 100, 1).await, None);
    assert_eq!(down(&store, &shop, 200, 2).await, None);
    assert_eq!(incidents(&store).await, []);

    assert_eq!(down(&store, &shop, 300, 3).await, Some(IncidentEvent::Opened));
    assert_eq!(down(&store, &shop, 400, 4).await, None);
    let mut expected = Incident {
        id: 1,
        monitor_id: Some(shop.id),
        title: "The shop is down".into(),
        reason: Some("10.0.0.7 refused".into()),
        by_hand: false,
        public: true,
        opened_at: 300,
        closed_at: None,
    };
    assert_eq!(incidents(&store).await, std::slice::from_ref(&expected));

    assert_eq!(up(&store, &shop, 500).await, Some(IncidentEvent::Closed));
    assert_eq!(up(&store, &shop, 600).await, None);
    expected.closed_at = Some(500);
    assert_eq!(incidents(&store).await, [expected]);

    // The next time is an incident of its own.
    assert_eq!(down(&store, &shop, 700, 3).await, Some(IncidentEvent::Opened));
    assert_eq!(incidents(&store).await.len(), 2);
}

#[tokio::test]
async fn a_restart_neither_loses_nor_doubles_one() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("antilia.db");
    let store = Store::open(&path).await.unwrap();
    let shop = shop(&store).await;
    assert_eq!(down(&store, &shop, 300, 3).await, Some(IncidentEvent::Opened));
    store.pool().close().await;

    let store = Store::open(&path).await.unwrap();
    assert_eq!(down(&store, &shop, 400, 4).await, None);
    assert_eq!(incidents(&store).await.len(), 1);
    store.pool().close().await;

    let store = Store::open(&path).await.unwrap();
    assert_eq!(up(&store, &shop, 500).await, Some(IncidentEvent::Closed));
    assert_eq!(incidents(&store).await[0].closed_at, Some(500));
}

#[tokio::test]
async fn one_whose_result_was_not_kept_opens_with_the_next() {
    let (store, _folder) = store().await;
    let shop = shop(&store).await;
    let mut write = store.write().await.unwrap();
    let failure = CheckResult::down(300, "refused");
    let event = follow(&mut write, &shop, &failure, 3).await.unwrap();
    assert_eq!(event, Some(IncidentEvent::Opened));
    drop(write);
    assert_eq!(incidents(&store).await, []);
    assert_eq!(down(&store, &shop, 400, 3).await, Some(IncidentEvent::Opened));
}

#[tokio::test]
async fn it_opens_late_when_fewer_failures_are_needed_than_there_were() {
    let (store, _folder) = store().await;
    let mut shop = shop(&store).await;
    assert_eq!(down(&store, &shop, 200, 2).await, None);
    shop.failures_to_open = 1;
    assert_eq!(down(&store, &shop, 300, 3).await, Some(IncidentEvent::Opened));
}

#[tokio::test]
async fn one_opened_by_hand_is_not_of_the_checks() {
    let (store, _folder) = store().await;
    let shop = shop(&store).await;
    open_by_hand(&store, &shop).await;
    assert_eq!(up(&store, &shop, 100).await, None);
    assert_eq!(down(&store, &shop, 300, 3).await, Some(IncidentEvent::Opened));
    assert_eq!(up(&store, &shop, 400).await, Some(IncidentEvent::Closed));
    let mut write = store.write().await.unwrap();
    monitor_paused(&mut write, shop.id, 500).await.unwrap();
    write.commit().await.unwrap();
    let closed: Vec<_> = incidents(&store).await.iter().map(|one| one.closed_at).collect();
    assert_eq!(closed, [None, Some(400)]);
}

#[tokio::test]
async fn each_monitor_has_its_own() {
    let (store, _folder) = store().await;
    let (first, second) = (shop(&store).await, shop(&store).await);
    assert_eq!(down(&store, &first, 300, 3).await, Some(IncidentEvent::Opened));
    assert_eq!(down(&store, &second, 310, 3).await, Some(IncidentEvent::Opened));
    assert_eq!(up(&store, &first, 400).await, Some(IncidentEvent::Closed));
    let closed: Vec<_> = incidents(&store).await.iter().map(|one| one.closed_at).collect();
    assert_eq!(closed, [Some(400), None]);
}

#[tokio::test]
async fn a_pause_closes_it_and_counts_the_failures_anew() {
    let (store, _folder) = store().await;
    let shop = shop(&store).await;
    down(&store, &shop, 300, 3).await;
    sqlx::query("UPDATE monitor_state SET failures_in_row = 3")
        .execute(store.pool())
        .await
        .unwrap();

    let mut write = store.write().await.unwrap();
    monitor_paused(&mut write, shop.id, 350).await.unwrap();
    write.commit().await.unwrap();

    assert_eq!(incidents(&store).await[0].closed_at, Some(350));
    let failures: u32 = sqlx::query_scalar("SELECT failures_in_row FROM monitor_state")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(failures, 0);
    let deliveries: i64 = sqlx::query_scalar("SELECT count(*) FROM delivery WHERE event = 'closed'")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(deliveries, 0);
}

#[tokio::test]
async fn it_never_ends_before_it_began() {
    let (store, _folder) = store().await;
    let shop = shop(&store).await;
    down(&store, &shop, 300, 3).await;
    // The clock was set back.
    assert_eq!(up(&store, &shop, 100).await, Some(IncidentEvent::Closed));
    assert_eq!(incidents(&store).await[0].closed_at, Some(300));
}

#[tokio::test]
async fn the_title_is_the_monitors_own_name_when_it_has_no_public_one() {
    let (store, _folder) = store().await;
    let mut shop = shop(&store).await;
    shop.public_name = " ".into();
    shop.public = false;
    down(&store, &shop, 300, 3).await;
    let incident = &incidents(&store).await[0];
    assert_eq!(incident.title, "shop-eu-1 is down");
    assert!(!incident.public);
}

#[tokio::test]
async fn recorded_results_open_and_close_it_over_a_restart() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("antilia.db");
    let store = Store::open(&path).await.unwrap();
    let shop = shop(&store).await;
    for at in [100, 200] {
        let kept = store.record(&shop, &CheckResult::down(at, "refused")).await.unwrap();
        assert_eq!(kept, Recorded::Kept(None));
    }
    store.pool().close().await;

    // The failures before the restart count.
    let store = Store::open(&path).await.unwrap();
    let kept = store.record(&shop, &CheckResult::down(300, "refused")).await.unwrap();
    assert_eq!(kept, Recorded::Kept(Some(IncidentEvent::Opened)));
    let kept = store.record(&shop, &CheckResult::down(400, "refused")).await.unwrap();
    assert_eq!(kept, Recorded::Kept(None));
    let kept = store.record(&shop, &CheckResult::up(500, 20)).await.unwrap();
    assert_eq!(kept, Recorded::Kept(Some(IncidentEvent::Closed)));
    let all = incidents(&store).await;
    assert_eq!(all.len(), 1);
    assert_eq!((all[0].opened_at, all[0].closed_at), (300, Some(500)));
}

#[tokio::test]
async fn an_answer_during_maintenance_closes_it_and_a_failure_opens_none() {
    let (store, _folder) = store().await;
    let shop = shop(&store).await;
    let at = 1_800_000_000_000;
    for minute in 0..3 {
        let failure = CheckResult::down(at + minute * MINUTE, "refused");
        store.record(&shop, &failure).await.unwrap();
    }
    let disks = Maintenance {
        id: 0,
        title: "New disks".into(),
        starts_at: at + 5 * MINUTE,
        ends_at: at + 60 * MINUTE,
        repeats: Repeats::Never,
        zone: "UTC".into(),
    };
    store.save_maintenance(&disks, &[shop.id]).await.unwrap();

    let answer = CheckResult::up(at + 10 * MINUTE, 20);
    let kept = store.record(&shop, &answer).await.unwrap();
    assert_eq!(kept, Recorded::Kept(Some(IncidentEvent::Closed)));
    assert_eq!(incidents(&store).await[0].closed_at, Some(answer.checked_at));

    for minute in 11..15 {
        let failure = CheckResult::down(at + minute * MINUTE, "refused");
        let kept = store.record(&shop, &failure).await.unwrap();
        assert_eq!(kept, Recorded::Kept(None));
    }
}

#[tokio::test]
async fn a_pause_gives_up_the_alerts_that_wait() {
    let (store, _folder) = store().await;
    store
        .add_channel(ChannelKind::Email, "Ana", "ana@example.com", None)
        .await
        .unwrap();
    let shop = shop(&store).await;
    down(&store, &shop, 300, 3).await;
    assert_eq!(store.first_deliveries().await.unwrap().len(), 1);
    assert!(store.pause_monitor(shop.id, true).await.unwrap());
    assert!(store.first_deliveries().await.unwrap().is_empty());
    let alert = &store.last_deliveries(1).await.unwrap()[0];
    assert_eq!(alert.last_error.as_deref(), Some("The monitor was paused."));
}

#[tokio::test]
async fn one_of_a_monitor_made_public_is_shown_by_its_public_name() {
    let (store, _folder) = store().await;
    let mut shop = shop(&store).await;
    shop.public = false;
    shop.public_name = String::new();
    assert!(store.save_monitor(&shop).await.unwrap());
    let mut shop = store.monitor(shop.id).await.unwrap().unwrap();
    down(&store, &shop, 300, 3).await;
    open_by_hand(&store, &shop).await;

    shop.public = true;
    shop.public_name = "The shop".into();
    assert!(store.save_monitor(&shop).await.unwrap());
    let all = incidents(&store).await;
    assert_eq!((all[0].title.as_str(), all[0].public), ("The shop is down", true));
    assert_eq!((all[1].title.as_str(), all[1].public), ("By hand", false));
}

/// Deleting a monitor deletes its incidents, and each of them its alerts: without an index each reads them all.
#[tokio::test]
async fn what_is_of_a_monitor_or_an_incident_is_found_by_an_index() {
    let (store, _folder) = store().await;
    for (sql, index) in [
        ("SELECT 1 FROM incident WHERE monitor_id = 1", "incident_of_monitor"),
        ("SELECT 1 FROM delivery WHERE incident_id = 1", "delivery_of_incident"),
    ] {
        let explain = sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}"));
        let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(explain).fetch_all(store.pool()).await.unwrap();
        assert!(plan[0].3.contains(index), "{plan:?}");
    }
}
