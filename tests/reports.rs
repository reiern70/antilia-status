//! A job calls its secret address, and is late when it does not.

mod common;

use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use antilia_status::bell::Bell;
use antilia_status::checks::Checker;
use antilia_status::maintenance::{Maintenance, Repeats};
use antilia_status::monitor::Monitor;
use antilia_status::now;
use antilia_status::reports::{self, ReportAddress};
use antilia_status::scheduler;
use antilia_status::store::{Recorded, Store};
use common::{Site, monitor, store};
use http::{Method, StatusCode};

const HOUR: i64 = 3_600_000;

/// A job that reports each hour, and may be a minute late.
async fn job(store: &Store) -> (Monitor, String) {
    let key = reports::new_key();
    let given = Monitor {
        interval_s: 3600,
        timeout_s: 60,
        report_key: Some(key.clone()),
        ..monitor("Backup", "report", "")
    };
    let id = store.add_monitor(&given).await.unwrap();
    (store.monitor(id).await.unwrap().unwrap(), key)
}

/// When the monitor is due, and when its job last reported.
async fn state(store: &Store, id: i64) -> (i64, Option<i64>) {
    sqlx::query_as("SELECT next_check_at, reported_at FROM monitor_state WHERE monitor_id = ?")
        .bind(id)
        .fetch_one(store.pool())
        .await
        .unwrap()
}

async fn set(store: &Store, id: i64, change: &'static str) {
    sqlx::query(change).bind(id).execute(store.pool()).await.unwrap();
}

#[tokio::test]
async fn a_job_reports_with_get_and_post_and_no_login() {
    for method in [Method::GET, Method::POST] {
        let site = Site::new().await;
        let (job, key) = job(&site.store).await;
        let mut caller = site.visitor();
        let before = now();
        let answer = if method == Method::GET {
            caller.fetch_url(reports::path(&key)).await
        } else {
            let params = serde_json::from_value(serde_json::json!({ "key": key })).unwrap();
            caller
                .post_resource::<ReportAddress>(params)
                .without_token()
                .body("text/plain", vec![b'x'; 3 * 1024 * 1024])
                .send()
                .await
        };
        assert_eq!((answer.status(), answer.text()), (StatusCode::OK, "OK\n"), "{method}");
        let (due_at, reported_at) = state(&site.store, job.id).await;
        let reported_at = reported_at.unwrap();
        assert!((before..=now()).contains(&reported_at));
        assert_eq!(due_at, reported_at + HOUR + 60_000);
    }
}

#[tokio::test]
async fn an_unknown_key_is_not_found_and_not_told_back() {
    let site = Site::new().await;
    let (job, key) = job(&site.store).await;
    let mut caller = site.visitor();
    let unknown = reports::new_key();
    for wrong in [unknown.as_str(), "x", &key.to_uppercase(), &key[1..], &"a".repeat(5000)] {
        let answer = caller.fetch_url(reports::path(wrong)).await;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND);
        assert!(!answer.text().contains(&key));
    }
    // The key a monitor no longer has calls nothing.
    set(
        &site.store,
        job.id,
        "UPDATE monitor SET kind = 'http', report_key = NULL WHERE id = ?",
    )
    .await;
    let answer = caller.fetch_url(reports::path(&key)).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    assert_eq!(state(&site.store, job.id).await, (0, None));
}

#[tokio::test]
async fn a_job_has_a_whole_interval_and_is_late_after_it() {
    let (store, _folder) = store().await;
    let (job, _) = job(&store).await;

    let before = now();
    assert_eq!(reports::late(&store, &job).await.unwrap(), None);
    let (due_at, _) = state(&store, job.id).await;
    assert!(due_at >= before + HOUR + 60_000);
    // Asked again before it is due.
    assert_eq!(reports::late(&store, &job).await.unwrap(), None);
    assert_eq!(state(&store, job.id).await.0, due_at);

    set(
        &store,
        job.id,
        "UPDATE monitor_state SET next_check_at = 1 WHERE monitor_id = ?",
    )
    .await;
    let failed = reports::late(&store, &job).await.unwrap().unwrap();
    assert!(!failed.up);
    assert_eq!(
        failed.reason.as_deref(),
        Some("The job did not report in time. It has never reported.")
    );
    // It is due until the failure is kept: a stop before that has it found again.
    assert_eq!(state(&store, job.id).await.0, 1);
    assert!(reports::late(&store, &job).await.unwrap().is_some());
}

/// Has the scheduler look at the late `job`, and gives when it looks again.
async fn looked_at(store: &Store, job: &Monitor) -> i64 {
    set(
        store,
        job.id,
        "UPDATE monitor_state SET next_check_at = 1 WHERE monitor_id = ?",
    )
    .await;
    let bell = Bell::default();
    let scheduler = tokio::spawn(scheduler::check_monitors(store.clone(), Checker::default(), bell));
    let looked = async {
        while state(store, job.id).await.0 == 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), looked).await.unwrap();
    scheduler.abort();
    state(store, job.id).await.0
}

async fn open_incidents(store: &Store) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM incident WHERE closed_at IS NULL")
        .fetch_one(store.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn each_interval_without_a_report_is_one_more_failure() {
    let (store, _folder) = store().await;
    let (job, _) = job(&store).await;
    let before = now();
    let next = looked_at(&store, &job).await;
    assert!((before + HOUR..=now() + HOUR).contains(&next));
    assert_eq!(result(&store, job.id).await.1, 1);
}

#[tokio::test]
async fn a_job_late_during_maintenance_is_looked_at_again_when_that_ends() {
    let (store, _folder) = store().await;
    let (job, _) = job(&store).await;
    let ends_at = now() + 60_000;
    let backup = Maintenance {
        id: 0,
        title: "Backup".into(),
        starts_at: now() - 60_000,
        ends_at,
        repeats: Repeats::Daily,
        zone: "UTC".into(),
    };
    let id = store.save_maintenance(&backup, &[job.id]).await.unwrap().unwrap();
    assert_eq!(looked_at(&store, &job).await, ends_at);
    assert_eq!(open_incidents(&store).await, 0);

    // As if it were over.
    store.delete_maintenance(id).await.unwrap();
    looked_at(&store, &job).await;
    assert_eq!(open_incidents(&store).await, 1);
}

#[tokio::test]
async fn a_job_that_reported_since_it_was_found_late_is_not_late() {
    let (store, _folder) = store().await;
    let (job, _) = job(&store).await;
    set(
        &store,
        job.id,
        "UPDATE monitor_state SET next_check_at = 1 WHERE monitor_id = ?",
    )
    .await;
    let late = reports::late(&store, &job).await.unwrap().unwrap();
    assert!(store.job_reported(&job).await.unwrap().is_some());
    let due_at = state(&store, job.id).await.0;
    let recorded = store.record_and_plan(&job, &late, now() + HOUR).await.unwrap();
    assert_eq!(recorded, Recorded::Stale);
    assert_eq!(state(&store, job.id).await.0, due_at);
}

#[tokio::test]
async fn another_name_leaves_a_job_its_time() {
    let (store, _folder) = store().await;
    let (mut job, _) = job(&store).await;
    set(
        &store,
        job.id,
        "UPDATE monitor_state SET next_check_at = 77 WHERE monitor_id = ?",
    )
    .await;
    job.name = "Nightly backup".into();
    job.public = true;
    assert!(store.save_monitor(&job).await.unwrap());
    assert_eq!(state(&store, job.id).await.0, 77);

    // Another interval has it start anew.
    let mut job = store.monitor(job.id).await.unwrap().unwrap();
    job.interval_s = 7200;
    assert!(store.save_monitor(&job).await.unwrap());
    assert_eq!(state(&store, job.id).await.0, 0);
}

/// What a test logs.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_report_that_cannot_be_kept_is_asked_for_again_and_its_key_not_logged() {
    let site = Site::new().await;
    let (_, key) = job(&site.store).await;
    let log = Log::default();
    let writer = log.clone();
    let logged = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_writer(move || writer.clone())
        .finish();
    let _logged = tracing::subscriber::set_default(logged);
    site.store.pool().close().await;

    let answer = site.visitor().fetch_url(reports::path(&key)).await;
    assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("a report was not taken"), "{log}");
    assert!(!log.contains(&key), "{log}");
}

#[tokio::test]
async fn a_report_that_came_just_before_is_not_late() {
    let (store, _folder) = store().await;
    let (job, _) = job(&store).await;
    set(
        &store,
        job.id,
        "UPDATE monitor_state SET next_check_at = 1 WHERE monitor_id = ?",
    )
    .await;
    assert!(store.job_reported(&job).await.unwrap().is_some());
    assert_eq!(reports::late(&store, &job).await.unwrap(), None);
}

#[tokio::test]
async fn a_paused_or_changed_monitor_is_not_late() {
    let (store, _folder) = store().await;
    let (job, _) = job(&store).await;
    set(
        &store,
        job.id,
        "UPDATE monitor_state SET next_check_at = 1 WHERE monitor_id = ?",
    )
    .await;
    set(&store, job.id, "UPDATE monitor SET paused = 1 WHERE id = ?").await;
    assert_eq!(reports::late(&store, &job).await.unwrap(), None);
    set(
        &store,
        job.id,
        "UPDATE monitor SET paused = 0, revision = 2 WHERE id = ?",
    )
    .await;
    assert_eq!(reports::late(&store, &job).await.unwrap(), None);
    assert_eq!(state(&store, job.id).await.0, 1);
}

#[tokio::test]
async fn repeated_reports_are_one_unless_the_job_was_down() {
    let (store, _folder) = store().await;
    let (job, _) = job(&store).await;
    assert!(store.job_reported(&job).await.unwrap().is_some());
    set(&store, job.id, "UPDATE monitor_state SET up = 1 WHERE monitor_id = ?").await;
    assert_eq!(store.job_reported(&job).await.unwrap(), None);
    set(&store, job.id, "UPDATE monitor_state SET up = 0 WHERE monitor_id = ?").await;
    assert!(store.job_reported(&job).await.unwrap().is_some());
}

#[tokio::test]
async fn a_late_job_is_down_until_it_reports() {
    let (store, _folder) = store().await;
    let (job, key) = job(&store).await;
    set(
        &store,
        job.id,
        "UPDATE monitor_state SET next_check_at = 1 WHERE monitor_id = ?",
    )
    .await;
    let failed = reports::late(&store, &job).await.unwrap().unwrap();
    assert!(matches!(store.record(&job, &failed).await.unwrap(), Recorded::Kept(_)));
    assert_eq!(result(&store, job.id).await, (Some(false), 1, failed.reason));

    assert!(reports::receive(&store, &Bell::default(), &key).await.unwrap());
    assert_eq!(result(&store, job.id).await, (Some(true), 0, None));
    assert_eq!(reports::late(&store, &job).await.unwrap(), None);
}

/// The last result of the monitor: whether it was up, its failures in a row, and its reason.
async fn result(store: &Store, id: i64) -> (Option<bool>, u32, Option<String>) {
    sqlx::query_as("SELECT up, failures_in_row, reason FROM monitor_state WHERE monitor_id = ?")
        .bind(id)
        .fetch_one(store.pool())
        .await
        .unwrap()
}
