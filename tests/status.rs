//! The public status page: what it shows, and what it never does.

mod common;

use antilia_status::checks::CheckResult;
use antilia_status::maintenance::{Maintenance, Repeats};
use antilia_status::monitor::{Kind, Monitor};
use antilia_status::now;
use antilia_status::store::Store;
use antilia_status::store::public::PublicState;
use bails_test::Tester;
use common::{Site, monitor};
use http::StatusCode;
use http::header::CACHE_CONTROL;

const DAY: i64 = 24 * 60 * 60 * 1000;

/// Adds `monitor`, checked once and up.
async fn add(store: &Store, monitor: Monitor) -> i64 {
    let id = store.add_monitor(&monitor).await.unwrap();
    sqlx::query("UPDATE monitor_state SET checked_at = ?, up = 1, reason = 'secret reason' WHERE monitor_id = ?")
        .bind(now())
        .bind(id)
        .execute(store.pool())
        .await
        .unwrap();
    id
}

fn public(name: &str) -> Monitor {
    Monitor {
        public: true,
        ..monitor(name, Kind::Http, "https://hidden.example/health?token=secret-token")
    }
}

/// Adds an incident, open unless `closed_at` is given, whose reason is a secret.
async fn incident(store: &Store, monitor: Option<i64>, title: &str, shown: bool, closed_at: Option<i64>) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO incident (monitor_id, title, reason, by_hand, public, opened_at, closed_at)
         VALUES (?, ?, 'secret reason of hidden.example', ?, ?, ?, ?) RETURNING id",
    )
    .bind(monitor)
    .bind(title)
    .bind(monitor.is_none())
    .bind(shown)
    .bind(closed_at.unwrap_or_else(now) - 125 * 60_000)
    .bind(closed_at)
    .fetch_one(store.pool())
    .await
    .unwrap()
}

async fn note(store: &Store, incident: i64, text: &str) {
    sqlx::query("INSERT INTO incident_note (incident_id, written_at, text) VALUES (?, ?, ?)")
        .bind(incident)
        .bind(now())
        .bind(text)
        .execute(store.pool())
        .await
        .unwrap();
}

async fn day(store: &Store, monitor: i64, days_ago: i64, checks: i64, failures: i64) {
    sqlx::query("INSERT INTO summary VALUES (?, 'day', ?, ?, ?, 0, 0, 0, NULL)")
        .bind(monitor)
        .bind((now().div_euclid(DAY) - days_ago) * DAY)
        .bind(checks)
        .bind(failures)
        .execute(store.pool())
        .await
        .unwrap();
}

async fn open(site: &Site) -> Tester {
    let mut visitor = site.visitor();
    visitor.get("/").await;
    visitor.assert_status(StatusCode::OK);
    visitor
}

#[tokio::test]
async fn it_shows_the_chosen_monitors_in_their_groups() {
    let site = Site::new().await;
    add(&site.store, public("Mail")).await;
    let shop = Monitor {
        public_name: "Our shop".into(),
        public_group: "Web".into(),
        ..public("internal-shop-7")
    };
    add(&site.store, shop).await;
    add(&site.store, monitor("Payroll", Kind::Http, "https://payroll.example")).await;

    let page = open(&site).await;
    page.assert_text("overall", "All services are up.")
        .assert_text("groups:0:name", "Web")
        .assert_text("groups:0:monitors:0:name", "Our shop")
        .assert_text("groups:0:monitors:0:state", "Up")
        .assert_text("groups:1:name", "Other services")
        .assert_text("groups:1:monitors:0:name", "Mail")
        .assert_invisible("open")
        .assert_invisible("closed")
        .assert_invisible("planned")
        .assert_not_contains("Payroll")
        .assert_not_contains("internal-shop-7");
}

#[tokio::test]
async fn no_address_reason_or_key_shows() {
    let site = Site::new().await;
    let job = Monitor {
        report_key: Some("secret-key".into()),
        kind: Kind::Report,
        contains: "secret-text".into(),
        ..public("Backup")
    };
    let id = add(&site.store, job).await;
    incident(&site.store, Some(id), "Backup is late", true, None).await;
    incident(&site.store, Some(id), "Backup was late", true, Some(now())).await;

    let page = open(&site).await;
    page.assert_contains("Backup is late")
        .assert_contains("Backup was late");
    for hidden in ["secret", "hidden.example"] {
        page.assert_not_contains(hidden);
    }
}

#[tokio::test]
async fn an_open_incident_makes_its_monitor_down_and_shows_with_its_notes() {
    let site = Site::new().await;
    let id = add(&site.store, public("Shop")).await;
    add(&site.store, public("Mail")).await;
    let incident = incident(&site.store, Some(id), "Shop does not answer", true, None).await;
    note(&site.store, incident, "We are looking.").await;
    note(&site.store, incident, "We found it.").await;

    let page = open(&site).await;
    page.assert_text("overall", "Some services are down.")
        .assert_text("groups:0:monitors:1:name", "Shop")
        .assert_text("groups:0:monitors:1:state", "Down")
        .assert_text("open:rows:0:incident:title", "Shop does not answer")
        .assert_text("open:rows:0:incident:notes:0:text", "We found it.")
        .assert_text("open:rows:0:incident:notes:1:text", "We are looking.")
        .assert_invisible("closed");
}

#[tokio::test]
async fn only_the_chosen_incidents_of_the_last_days_show() {
    let site = Site::new().await;
    let shop = add(&site.store, public("Shop")).await;
    let payroll = add(&site.store, monitor("Payroll", Kind::Http, "https://payroll.example")).await;
    let closed = Some(now() - DAY);
    incident(&site.store, Some(shop), "Shop was down", true, closed).await;
    incident(&site.store, None, "Late deliveries", true, closed).await;
    incident(&site.store, None, "Private matter", false, None).await;
    incident(&site.store, Some(shop), "Kept private", false, closed).await;
    incident(&site.store, Some(shop), "Long ago", true, Some(now() - 100 * DAY)).await;
    // It was public when the incident opened, and is no more.
    incident(&site.store, Some(payroll), "Payroll stopped", true, None).await;

    let page = open(&site).await;
    page.assert_text("overall", "All services are up.")
        .assert_invisible("open")
        .assert_text("closed:rows:0:incident:title", "Late deliveries")
        .assert_text("closed:rows:1:incident:title", "Shop was down")
        .assert_contains("lasted 2 h 5 min");
    for hidden in ["Private matter", "Kept private", "Long ago", "Payroll"] {
        page.assert_not_contains(hidden);
    }
}

#[tokio::test]
async fn what_people_wrote_is_escaped() {
    let site = Site::new().await;
    let bad = "<script>alert(1)</script>";
    let shop = Monitor {
        public_group: bad.into(),
        ..public(bad)
    };
    let id = add(&site.store, shop).await;
    let incident = incident(&site.store, Some(id), bad, true, None).await;
    note(&site.store, incident, bad).await;

    let page = open(&site).await;
    page.assert_text("groups:0:name", bad)
        .assert_text("groups:0:monitors:0:name", bad)
        .assert_text("open:rows:0:incident:title", bad)
        .assert_text("open:rows:0:incident:notes:0:text", bad)
        .assert_not_contains("<script>alert");
}

#[tokio::test]
async fn the_strip_has_the_last_90_days_and_their_uptime() {
    let site = Site::new().await;
    let id = add(&site.store, public("Shop")).await;
    day(&site.store, id, 0, 100, 0).await;
    day(&site.store, id, 1, 100, 1).await;
    day(&site.store, id, 89, 100, 99).await;
    day(&site.store, id, 90, 100, 100).await;

    let page = open(&site).await;
    page.assert_attribute(
        "groups:0:monitors:0:days",
        "aria-label",
        "The last 90 days: 1 without failures, 1 with some failures, 1 with many failures, 87 without data.",
    )
    .assert_text("groups:0:monitors:0:uptime", "66.66 % up")
    .assert_not_contains("style=");
}

#[tokio::test]
async fn a_visit_keeps_no_session_and_caches_may_share_it() {
    let site = Site::new().await;
    let mut page = open(&site).await;
    assert!(page.take_set_cookies().is_empty());
    assert_eq!(page.headers()[CACHE_CONTROL], "public, max-age=10");
}

#[tokio::test]
async fn the_readers_of_some_seconds_share_one_reading() {
    let site = Site::new().await;
    open(&site).await;
    add(&site.store, public("Shop")).await;
    open(&site).await.assert_not_contains("Shop");
}

#[tokio::test]
async fn a_maintenance_shows_before_and_during_with_its_public_monitors_only() {
    let site = Site::new().await;
    let shop = add(&site.store, public("Shop")).await;
    let payroll = add(&site.store, monitor("Payroll", Kind::Http, "https://payroll.example")).await;
    let hour = 60 * 60 * 1000;
    for (title, starts_at) in [
        ("New disks", now() - hour),
        ("New cables", now() + 2 * DAY),
        ("Far away", now() + 30 * DAY),
    ] {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO maintenance (title, starts_at, ends_at, repeats) VALUES (?, ?, ?, 'never') RETURNING id",
        )
        .bind(title)
        .bind(starts_at)
        .bind(starts_at + 2 * hour)
        .fetch_one(site.store.pool())
        .await
        .unwrap();
        for monitor in [shop, payroll] {
            sqlx::query("INSERT INTO maintenance_monitor VALUES (?, ?)")
                .bind(id)
                .bind(monitor)
                .execute(site.store.pool())
                .await
                .unwrap();
        }
    }

    let page = open(&site).await;
    page.assert_text("overall", "There is planned maintenance now.")
        .assert_text("groups:0:monitors:0:state", "In maintenance")
        .assert_text("planned:rows:0:title", "New disks")
        .assert_text("planned:rows:0:when", "On now:")
        .assert_text("planned:rows:0:monitors", "Shop")
        .assert_text("planned:rows:1:title", "New cables")
        .assert_text("planned:rows:1:when", "Planned:")
        .assert_not_contains("Far away")
        .assert_not_contains("Payroll");
}

/// Whatever happened, the public page and the pages of the administrator go by the same.
#[tokio::test]
async fn it_says_of_a_monitor_what_the_administrator_reads() {
    let mut site = Site::new().await;
    let id = site.store.add_monitor(&public("Shop")).await.unwrap();
    let shop = async || site.store.monitor(id).await.unwrap().unwrap();
    let mut at = now() - 60_000;
    let mut fail = async || {
        at += 1000;
        let failure = CheckResult::down(at, "Refused.");
        site.store.record(&shop().await, &failure).await.unwrap();
    };
    let mut said = Vec::new();
    let mut say = async || {
        let state = site.store.states(Some(id), now()).await.unwrap()[&id];
        let public = site.store.public(now(), 0).await.unwrap();
        said.push((state.word(), public.monitors[0].state));
    };
    say().await;
    fail().await;
    say().await;
    fail().await;
    fail().await;
    say().await;
    let mut other = shop().await;
    other.address = "https://other.example".into();
    assert!(site.store.save_monitor(&other).await.unwrap());
    say().await;
    let disks = Maintenance {
        id: 0,
        title: "New disks".into(),
        starts_at: now() - 60_000,
        ends_at: now() + 60_000,
        repeats: Repeats::Never,
        zone: "UTC".into(),
    };
    site.store.save_maintenance(&disks, &[id]).await.unwrap();
    say().await;
    assert_eq!(
        said,
        [
            ("Not checked yet", PublicState::New),
            ("Failing", PublicState::Up),
            ("Down", PublicState::Down),
            ("Down", PublicState::Down),
            ("Maintenance", PublicState::Maintenance),
        ]
    );
    site.tester.get("/admin").await;
    site.tester.assert_text("board:totals", "1 maintenance");
}
