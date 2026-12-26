//! The history of the checks: what recording keeps, how it is read by period, and what is removed.

mod common;

use std::time::Instant;

use antilia_status::checks::CheckResult;
use antilia_status::figures::Summary;
use antilia_status::monitor::{Kind, Monitor};
use antilia_status::store::{Keep, MonitorState, Recorded, ResultOrder, Span, Store, Wanted};
use common::{monitor, store};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// The start of a day.
const START: i64 = 20_000 * DAY;

async fn added(store: &Store) -> Monitor {
    let id = store
        .add_monitor(&monitor("Shop", Kind::Http, "https://shop.example"))
        .await
        .unwrap();
    store.monitor(id).await.unwrap().unwrap()
}

async fn keep(store: &Store, monitor: &Monitor, result: CheckResult) {
    assert!(matches!(
        store.record(monitor, &result).await.unwrap(),
        Recorded::Kept(_)
    ));
}

async fn summaries(store: &Store, monitor: &Monitor, span: Span) -> Vec<Summary> {
    store.summaries(monitor.id, span, 0, i64::MAX).await.unwrap()
}

async fn count(store: &Store, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(store.pool())
        .await
        .unwrap()
}

fn wanted(monitor: i64, from: i64, to: i64, failures_only: bool) -> Wanted {
    Wanted {
        monitor,
        from,
        to,
        failures_only,
    }
}

#[tokio::test]
async fn results_add_up_by_hour_and_by_day() {
    let (store, _folder) = store().await;
    let shop = added(&store).await;
    keep(&store, &shop, CheckResult::up(START, 100)).await;
    keep(&store, &shop, CheckResult::up(START + MINUTE, 300)).await;
    keep(&store, &shop, CheckResult::down(START + 2 * MINUTE, "No answer.")).await;
    keep(&store, &shop, CheckResult::up(START + HOUR, 500)).await;
    keep(&store, &shop, CheckResult::up(START + DAY, 50)).await;

    let summary = |start_at, checks, failures, timed, millis_sum, p95| Summary {
        start_at,
        checks,
        failures,
        maintenance: 0,
        timed,
        millis_sum,
        millis_p95: Some(p95),
    };
    assert_eq!(
        summaries(&store, &shop, Span::Hour).await,
        [
            summary(START, 3, 1, 2, 400, 300),
            summary(START + HOUR, 1, 0, 1, 500, 500),
            summary(START + DAY, 1, 0, 1, 50, 50),
        ]
    );
    assert_eq!(
        summaries(&store, &shop, Span::Day).await,
        [summary(START, 4, 1, 3, 900, 500), summary(START + DAY, 1, 0, 1, 50, 50),]
    );
    let first_day = store
        .summaries_of(&[shop.id, 99], Span::Day, START, START + DAY)
        .await
        .unwrap();
    assert_eq!(first_day.len(), 1);
    assert_eq!(first_day[&shop.id].len(), 1);
}

#[tokio::test]
async fn the_state_is_that_of_the_last_result() {
    let (store, _folder) = store().await;
    let shop = added(&store).await;
    let state = async || {
        let state = store.state(shop.id).await.unwrap().unwrap();
        let MonitorState {
            failures_in_row,
            checked_at,
            up,
            millis,
            reason,
            cert_expires_at,
            ..
        } = state;
        (failures_in_row, checked_at, up, millis, reason, cert_expires_at)
    };
    assert_eq!(state().await, (0, None, None, None, None, None));
    let good = CheckResult {
        cert_expires_at: Some(9),
        ..CheckResult::up(START, 100)
    };
    keep(&store, &shop, good).await;
    assert_eq!(state().await, (0, Some(START), Some(true), Some(100), None, Some(9)));
    keep(&store, &shop, CheckResult::down(START + 1, "First.")).await;
    keep(&store, &shop, CheckResult::down(START + 2, "Second.")).await;
    assert_eq!(
        state().await,
        (2, Some(START + 2), Some(false), None, Some("Second.".into()), Some(9))
    );
    keep(&store, &shop, CheckResult::up(START + 3, 80)).await;
    assert_eq!(state().await, (0, Some(START + 3), Some(true), Some(80), None, Some(9)));
}

#[tokio::test]
async fn a_check_of_a_monitor_changed_meanwhile_keeps_nothing() {
    let (store, _folder) = store().await;
    let result = CheckResult::up(START, 100);
    for change in [
        "UPDATE monitor SET revision = revision + 1",
        "UPDATE monitor SET paused = 1",
        "DELETE FROM monitor",
    ] {
        let shop = added(&store).await;
        sqlx::query(change).execute(store.pool()).await.unwrap();
        assert_eq!(store.record(&shop, &result).await.unwrap(), Recorded::Stale, "{change}");
    }
    assert_eq!(count(&store, "check_result").await, 0);
    assert_eq!(count(&store, "summary").await, 0);
}

#[tokio::test]
async fn a_report_wins_over_the_lateness_recorded_after_it() {
    let (store, _folder) = store().await;
    let backup = added(&store).await;
    let report = CheckResult {
        millis: None,
        ..CheckResult::up(START + 1, 0)
    };
    keep(&store, &backup, report).await;
    let late = CheckResult::down(START, "The job did not report.");
    assert_eq!(store.record(&backup, &late).await.unwrap(), Recorded::Stale);
    let day = summaries(&store, &backup, Span::Day).await[0];
    assert_eq!((day.checks, day.failures, day.timed, day.millis_p95), (1, 0, 0, None));

    // The clock was a year ahead, and was set right.
    sqlx::query("UPDATE monitor_state SET checked_at = ?")
        .bind(antilia_status::now() + 365 * DAY)
        .execute(store.pool())
        .await
        .unwrap();
    keep(&store, &backup, late).await;
}

#[tokio::test]
async fn results_are_read_by_period_and_up_to_a_limit() {
    let (store, _folder) = store().await;
    let (shop, mail) = (added(&store).await, added(&store).await);
    for minute in 0..5 {
        keep(
            &store,
            &shop,
            CheckResult::up(START + minute * MINUTE, 100 + minute as u32),
        )
        .await;
    }
    keep(&store, &mail, CheckResult::down(START, "é".repeat(2000))).await;

    let times = async |from, until, limit| -> Vec<i64> {
        let results = store
            .results(wanted(shop.id, from, until, false), ResultOrder::NewestFirst, limit, 0)
            .await
            .unwrap();
        results
            .iter()
            .map(|result| (result.checked_at - START) / MINUTE)
            .collect()
    };
    assert_eq!(times(START + MINUTE, START + 4 * MINUTE, 10).await, [3, 2, 1]);
    assert_eq!(times(0, i64::MAX, 2).await, [4, 3]);

    let slowest = store
        .results(wanted(shop.id, 0, i64::MAX, false), ResultOrder::SlowestFirst, 2, 1)
        .await
        .unwrap();
    let slowest: Vec<_> = slowest.iter().map(|result| result.millis).collect();
    assert_eq!(slowest, [Some(103), Some(102)]);
    let count = store
        .count_results(wanted(shop.id, START + MINUTE, i64::MAX, false))
        .await;
    assert_eq!(count.unwrap(), 4);

    let failures = store
        .results(wanted(shop.id, 0, i64::MAX, true), ResultOrder::NewestFirst, 10, 0)
        .await
        .unwrap();
    assert_eq!(failures, []);
    let points = store.points(shop.id, START + MINUTE, START + 3 * MINUTE).await.unwrap();
    let points: Vec<_> = points.iter().map(|point| point.millis).collect();
    assert_eq!(points, [Some(101), Some(102)]);

    let points = store.last_points(&[shop.id, mail.id], 2).await.unwrap();
    let of_shop: Vec<_> = points[&shop.id].iter().map(|point| point.millis).collect();
    assert_eq!(of_shop, [Some(103), Some(104)]);
    assert!(!points[&mail.id][0].up);

    let failed = &store
        .results(wanted(mail.id, 0, i64::MAX, true), ResultOrder::NewestFirst, 1, 0)
        .await
        .unwrap()[0];
    assert_eq!(failed.reason, Some("é".repeat(500)));
}

#[tokio::test]
async fn what_is_too_old_is_removed_and_its_summaries_stay() {
    let (store, _folder) = store().await;
    let shop = added(&store).await;
    // More than are removed at once.
    sqlx::query(
        "WITH RECURSIVE n (i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 2499)
         INSERT INTO check_result (monitor_id, checked_at, up, millis) SELECT ?, ? + i, 1, 100 FROM n",
    )
    .bind(shop.id)
    .bind(START - DAY)
    .execute(store.pool())
    .await
    .unwrap();
    for (at, millis) in [(START, 100), (START + 10 * DAY, 200)] {
        keep(&store, &shop, CheckResult::up(at, millis)).await;
    }
    let keep_all = Keep {
        results: 7,
        hours: 30,
        days: 60,
    };
    assert_eq!(store.remove_old(keep_all, START + 10 * DAY).await.unwrap(), 2501);
    assert_eq!(count(&store, "check_result").await, 1);
    assert_eq!(summaries(&store, &shop, Span::Hour).await.len(), 2);

    // The results of the first day are gone: the next check leaves its percentile as it was.
    let before = summaries(&store, &shop, Span::Day).await[0];
    sqlx::query("DELETE FROM summary WHERE start_at > ?")
        .bind(START)
        .execute(store.pool())
        .await
        .unwrap();
    keep(&store, &shop, CheckResult::up(START + 11 * DAY, 300)).await;
    assert_eq!(summaries(&store, &shop, Span::Day).await[0], before);

    store.remove_old(keep_all, START + 35 * DAY).await.unwrap();
    assert_eq!(summaries(&store, &shop, Span::Hour).await.len(), 1);
    assert_eq!(summaries(&store, &shop, Span::Day).await.len(), 2);
    store.remove_old(keep_all, START + 65 * DAY).await.unwrap();
    assert_eq!(summaries(&store, &shop, Span::Day).await.len(), 1);
}

/// Run by hand, in release mode: 300 monitors checked each minute for a year.
#[tokio::test]
#[ignore = "fills a database of hundreds of megabytes"]
async fn a_year_of_300_monitors_stays_quick() {
    let (store, _folder) = store().await;
    let mut monitors = Vec::new();
    for _ in 0..300 {
        monitors.push(added(&store).await);
    }
    let ids: Vec<i64> = monitors.iter().map(|monitor| monitor.id).collect();
    let end = START + 365 * DAY;
    for (span, days) in [(Span::Hour, 90), (Span::Day, 365)] {
        sqlx::query(
            "WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1)
             INSERT INTO summary SELECT m.id, ?2, ?3 - n.i * ?4, ?4 / 60000, 1, 0, ?4 / 60000 - 1, 100000, 150
             FROM monitor m, n",
        )
        .bind(days * DAY / span.millis())
        .bind(span)
        .bind(end)
        .bind(span.millis())
        .execute(store.pool())
        .await
        .unwrap();
    }
    // In the order they would come: all the monitors, minute after minute.
    sqlx::query(
        "WITH RECURSIVE n (i) AS (SELECT 7 * 1440 UNION ALL SELECT i - 1 FROM n WHERE i > 1)
         INSERT INTO check_result (monitor_id, checked_at, up, millis, status)
         SELECT m.id, ?1 - n.i * 60000 + m.id, 1, 50 + (n.i * m.id) % 200, 200 FROM n CROSS JOIN monitor m",
    )
    .bind(end)
    .execute(store.pool())
    .await
    .unwrap();

    let started = Instant::now();
    for minute in 0..5 {
        for monitor in &monitors {
            keep(
                &store,
                monitor,
                CheckResult::up(end + minute * MINUTE + monitor.id, 100),
            )
            .await;
        }
    }
    println!("a result recorded: {:?}", started.elapsed() / 1500);

    let started = Instant::now();
    let days = store
        .summaries_of(&ids, Span::Day, end - 89 * DAY, i64::MAX)
        .await
        .unwrap();
    println!("90 days of all: {:?}", started.elapsed());
    assert_eq!(days.values().map(Vec::len).sum::<usize>(), 300 * 90);

    let started = Instant::now();
    store.last_points(&ids, 30).await.unwrap();
    println!("the last 30 results of all: {:?}", started.elapsed());

    let started = Instant::now();
    let results = store
        .results(wanted(ids[0], end - DAY, end, false), ResultOrder::NewestFirst, 2000, 0)
        .await
        .unwrap();
    println!("a day of one: {:?}", started.elapsed());
    assert_eq!(results.len(), 1440);

    let started = Instant::now();
    let removed = store.remove_old(Keep::default(), end + HOUR).await.unwrap();
    println!("an hour removed, {removed} results: {:?}", started.elapsed());
}
