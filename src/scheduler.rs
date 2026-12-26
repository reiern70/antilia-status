//! Checks each monitor when it is due, and tells the open pages. Issue #5.
//!
//! When a monitor is due is in the database, `monitor_state.next_check_at`, so a restart goes on where the program
//! stopped. `0` is a monitor that is not planned yet: whoever adds one, or changes its settings, leaves it so and rings
//! the [`Bell`]. The time moves on once the result is kept: a check that a stop cuts short is made again at the start.
//!
//! A job that reports is due when its report is late; [`reports::late`] keeps its time.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use antilia_widgets::table::{MOST_PUSHED_KEYS, RowsPush};
use bails::push::{Push, Pusher};
use tokio::task::{Id, JoinError, JoinSet};
use tokio::time::{Instant, sleep, sleep_until};

use crate::bell::{Bell, CHANGED, Changes};
use crate::checks::Checker;
use crate::monitor::Monitor;
use crate::now;
use crate::pages::monitors::ROWS;
use crate::plugins::Outcome;
use crate::reports;
use crate::store::{Planned, Store};

/// The most checks that run at once.
const CHECKS_AT_ONCE: usize = 20;

/// The longest the scheduler sleeps, so that a clock that was set does not hold it.
const LONGEST_SLEEP: Duration = Duration::from_secs(60);

/// How long the scheduler waits after the database failed, and a monitor after its check did not come to an end.
const AFTER_FAILURE: Duration = Duration::from_secs(10);

/// The least time between two checks of a monitor, however often its settings change.
const BETWEEN_CHECKS: Duration = Duration::from_secs(1);

/// The least time between two pushes to the pages.
const BETWEEN_PUSHES: Duration = Duration::from_secs(1);

/// The longest until the maintenances are looked at again, as they, or the clock, may be changed meanwhile.
const BETWEEN_LOOKS: Duration = Duration::from_secs(10);

/// Checks the monitors as they are due, without end. Dropped, it drops the checks that run.
pub async fn check_monitors(store: Store, checker: Checker, bell: Bell) {
    Scheduler::new(store, bell, checker, CHECKS_AT_ONCE).run().await;
}

/// Who makes a check: the [`Checker`], but in tests.
trait Check: Send + Sync + 'static {
    fn check(&self, monitor: &Monitor) -> impl Future<Output = Outcome> + Send;
}

impl Check for Checker {
    fn check(&self, monitor: &Monitor) -> impl Future<Output = Outcome> + Send {
        self.check(monitor)
    }
}

struct Scheduler<C> {
    parts: Arc<Parts<C>>,
    at_once: usize,
    /// The checks that run, and the monitor of each: the only record that a monitor is being checked.
    tasks: JoinSet<Result<(), sqlx::Error>>,
    running: HashMap<Id, i64>,
    /// The monitors that are left alone until a time, since they were just checked, or their check did not come to an
    /// end.
    resting: HashMap<i64, Instant>,
}

/// What a check needs.
struct Parts<C> {
    store: Store,
    bell: Bell,
    checker: C,
}

impl<C: Check> Scheduler<C> {
    fn new(store: Store, bell: Bell, checker: C, at_once: usize) -> Self {
        Self {
            parts: Arc::new(Parts { store, bell, checker }),
            at_once,
            tasks: JoinSet::new(),
            running: HashMap::new(),
            resting: HashMap::new(),
        }
    }

    async fn run(mut self) {
        loop {
            let wait = match self.start_due().await {
                Ok(wait) => wait,
                Err(error) => {
                    tracing::error!(%error, "the monitors that are due could not be read");
                    // The bell and the end of a check do not cut this short: the database is left alone.
                    sleep(AFTER_FAILURE).await;
                    continue;
                }
            };
            tokio::select! {
                () = sleep(wait) => {}
                () = self.parts.bell.wait_for_monitors() => {}
                Some(ended) = self.tasks.join_next_with_id() => self.ended(ended),
            }
            // Those that ended meanwhile, so that they are looked at together.
            while let Some(ended) = self.tasks.try_join_next_with_id() {
                self.ended(ended);
            }
        }
    }

    /// Starts the checks that are due, as far as there is room, and says how long until the next.
    async fn start_due(&mut self) -> Result<Duration, sqlx::Error> {
        if self.tasks.len() >= self.at_once {
            // The end of a check wakes the scheduler.
            return Ok(LONGEST_SLEEP);
        }
        let planned = self.parts.store.planned().await?;
        let (now, instant) = (now(), Instant::now());
        self.resting.retain(|_, until| *until > instant);

        let mut wait = LONGEST_SLEEP;
        let mut due = Vec::new();
        for plan in planned {
            if self.running.values().any(|id| *id == plan.id) {
                continue;
            }
            let mut left = until_due(&plan, now);
            if let Some(until) = self.resting.get(&plan.id) {
                left = left.max(*until - instant);
            }
            if left.is_zero() {
                due.push(plan);
            } else {
                wait = wait.min(left);
            }
        }
        // The longest due first, so that none waits for ever when there are too many.
        for plan in due.into_iter().take(self.at_once - self.tasks.len()) {
            let parts = self.parts.clone();
            let task = self.tasks.spawn(async move { parts.check(plan.id).await });
            self.running.insert(task.id(), plan.id);
        }
        // Those without room wait for the end of a check.
        Ok(wait)
    }

    fn ended(&mut self, ended: Result<(Id, Result<(), sqlx::Error>), JoinError>) {
        let task = match &ended {
            Ok((task, _)) => *task,
            Err(error) => error.id(),
        };
        let Some(monitor) = self.running.remove(&task) else {
            return;
        };
        let rest = match ended {
            Ok((_, Ok(()))) => BETWEEN_CHECKS,
            Ok((_, Err(error))) => {
                tracing::error!(%error, monitor, "a check could not be made or kept");
                AFTER_FAILURE
            }
            Err(error) => {
                tracing::error!(%error, monitor, "a check failed to run");
                AFTER_FAILURE
            }
        };
        // One that failed is still due: without a rest it would be checked again at once, and again.
        self.resting.insert(monitor, Instant::now() + rest);
    }
}

impl<C: Check> Parts<C> {
    /// Checks the monitor `id`, keeps the result, and plans its next check.
    async fn check(&self, id: i64) -> Result<(), sqlx::Error> {
        // Read here, and not with the plan, so that the check has the settings of now.
        let Some(monitor) = self.store.monitor(id).await? else {
            return Ok(());
        };
        if monitor.paused {
            return Ok(());
        }
        let began = now();
        if monitor.is_reported() {
            if let Some(result) = reports::late(&self.store, &monitor).await? {
                // Each interval without a report is one more failure.
                let next = result.checked_at + millis(monitor.interval_s);
                let recorded = self.store.record_and_plan(&monitor, &result, next).await?;
                self.bell.recorded(id, recorded);
            }
            return Ok(());
        }
        let outcome = self.checker.check(&monitor).await;
        let next = next_check(monitor.id, monitor.interval_s, began, now());
        match outcome {
            Outcome::Found(result) => {
                let recorded = self.store.record_and_plan(&monitor, &result, next).await?;
                self.bell.recorded(id, recorded);
            }
            Outcome::CannotCheck(reason) => {
                if self.store.cannot_check(&monitor, &reason, next).await? {
                    self.bell.result_of(id);
                }
            }
        }
        Ok(())
    }
}

fn millis(seconds: u32) -> i64 {
    i64::from(seconds) * 1000
}

/// Whether `plan` holds no time to go by: none yet, or one so far ahead that the clock was set back since.
fn is_unplanned(plan: &Planned, now: i64) -> bool {
    let furthest = 2 * millis(plan.interval_s) + millis(plan.timeout_s);
    plan.next_check_at <= 0 || plan.next_check_at > now.saturating_add(furthest)
}

/// How long until the monitor of `plan` is due, nothing when it is.
fn until_due(plan: &Planned, now: i64) -> Duration {
    if is_unplanned(plan, now) {
        return Duration::ZERO;
    }
    Duration::from_millis(u64::try_from(plan.next_check_at.saturating_sub(now)).unwrap_or(0))
}

/// When the monitor `id` is checked next, after a check that ran from `began` to `ended`.
///
/// Each monitor has its own place within its interval, which follows from its id alone. So those of one interval are
/// spread over it, also after a restart or a stop had them all due together, and none drifts by the time its checks
/// take. The place comes at least half an interval after the last check began, and never before it ended: a check that
/// took longer than the interval skips places instead of catching up.
fn next_check(id: i64, interval_s: u32, began: i64, ended: i64) -> i64 {
    let interval = millis(interval_s.max(1));
    // Multiples of the golden ratio, whose fractions lie evenly in 0..1 however many there are.
    let fraction = id.cast_unsigned().wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let place = i64::try_from((u128::from(fraction) * u128::from(interval.cast_unsigned())) >> 64).unwrap_or(0);
    let after = (began + interval / 2).max(ended);
    after + 1 + (place - after - 1).rem_euclid(interval)
}

/// Tells the pages when a planned maintenance begins or ends, without end.
pub async fn follow_maintenance(store: Store, bell: Bell) {
    let mut before = None;
    loop {
        let at = now();
        let wait = match store.maintenances_on(at).await {
            Ok((on, next)) => {
                if before.as_ref().is_some_and(|before| *before != on) {
                    bell.changed();
                }
                before = Some(on);
                let left = next.map_or(i64::MAX, |next| next.saturating_sub(at).max(1));
                BETWEEN_LOOKS.min(Duration::from_millis(left.unsigned_abs()))
            }
            Err(error) => {
                tracing::error!(%error, "the planned maintenances could not be read");
                AFTER_FAILURE
            }
        };
        sleep(wait).await;
    }
}

/// Pushes what changed to the open pages, at most once a second, without end.
pub async fn tell_pages(pusher: Pusher, bell: Bell) {
    loop {
        let changes = bell.wait_for_changes().await;
        // A ring while the changes were taken leaves nothing for the next turn.
        if changes == Changes::default() {
            continue;
        }
        let next = Instant::now() + BETWEEN_PUSHES;
        // The table of the monitors takes the rows by their keys, unless `all` has it read them all again.
        if !changes.all {
            let ids: Vec<i64> = changes.monitors.iter().copied().collect();
            for ids in ids.chunks(MOST_PUSHED_KEYS) {
                pusher.send(ROWS, RowsPush::changed(ids).fire_of(ROWS));
            }
        }
        match Push::new().fire_of(CHANGED, &changes) {
            Ok(push) => pusher.send(CHANGED, push),
            Err(error) => tracing::error!(%error, "the pages could not be told of a change"),
        }
        sleep_until(next).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tempfile::TempDir;
    use tokio::task::JoinHandle;
    use tokio::time::timeout;

    use super::*;
    use crate::checks::CheckResult;
    use crate::plugins::Plugins;

    /// A place that is easy to read: 2023-11-14, 22:13:20.
    const NOW: i64 = 1_700_000_000_000;

    fn plan(next_check_at: i64) -> Planned {
        Planned {
            id: 1,
            next_check_at,
            interval_s: 60,
            timeout_s: 10,
        }
    }

    #[test]
    fn a_monitor_is_due_at_its_time_or_without_one() {
        assert_eq!(until_due(&plan(NOW + 1_500), NOW), Duration::from_millis(1_500));
        assert_eq!(until_due(&plan(NOW), NOW), Duration::ZERO);
        assert_eq!(until_due(&plan(NOW - 1), NOW), Duration::ZERO);
        assert_eq!(until_due(&plan(0), NOW), Duration::ZERO);
        // The clock was set back a day.
        assert_eq!(until_due(&plan(NOW + 86_400_000), NOW), Duration::ZERO);
        assert_eq!(until_due(&plan(i64::MAX), NOW), Duration::ZERO);
    }

    #[test]
    fn the_time_between_checks_is_the_interval() {
        for id in 1..100 {
            let first = next_check(id, 60, NOW, NOW + 200);
            assert!((30_000..=90_000).contains(&(first - NOW)), "{id}: {}", first - NOW);
            // Begun a little late, which does not add up.
            assert_eq!(next_check(id, 60, first + 40, first + 900), first + 60_000);
        }
    }

    #[test]
    fn a_check_longer_than_the_interval_skips_places() {
        let place = next_check(7, 10, NOW, NOW);
        let next = next_check(7, 10, place, place + 25_000);
        assert_eq!(next, place + 30_000);
    }

    #[test]
    fn monitors_are_spread_over_the_interval() {
        let mut seconds = [0; 60];
        for id in 1..=300 {
            let place = next_check(id, 60, NOW, NOW).rem_euclid(60_000);
            seconds[usize::try_from(place / 1000).unwrap()] += 1;
        }
        // Five a second would be even.
        assert!(seconds.iter().all(|count| (3..=7).contains(count)), "{seconds:?}");
    }

    /// A check that takes a while and remembers what it was asked.
    #[derive(Clone, Default)]
    struct Fake {
        takes: Duration,
        seen: Arc<Mutex<Seen>>,
    }

    #[derive(Default)]
    struct Seen {
        /// The name of the monitor of each check that began.
        began: Vec<String>,
        ended: usize,
        running: Vec<i64>,
        most_at_once: usize,
        twice_at_once: bool,
    }

    /// Takes a check out of those that run when it ends, also when it is dropped.
    struct Running(Arc<Mutex<Seen>>, i64);

    impl Drop for Running {
        fn drop(&mut self) {
            self.0.lock().unwrap().running.retain(|id| *id != self.1);
        }
    }

    impl Check for Fake {
        async fn check(&self, monitor: &Monitor) -> Outcome {
            {
                let mut seen = self.seen.lock().unwrap();
                seen.began.push(monitor.name.clone());
                seen.twice_at_once |= seen.running.contains(&monitor.id);
                seen.running.push(monitor.id);
                seen.most_at_once = seen.most_at_once.max(seen.running.len());
            }
            let _running = Running(self.seen.clone(), monitor.id);
            assert_ne!(monitor.name, "broken", "as the test wants");
            sleep(self.takes).await;
            self.seen.lock().unwrap().ended += 1;
            if monitor.name == "blind" {
                return Outcome::CannotCheck("as the test wants".into());
            }
            Outcome::Found(CheckResult::up(now(), 1))
        }
    }

    impl Fake {
        fn new(takes: Duration) -> Self {
            Self {
                takes,
                ..Self::default()
            }
        }

        fn count(&self, name: &str) -> usize {
            self.seen
                .lock()
                .unwrap()
                .began
                .iter()
                .filter(|seen| *seen == name)
                .count()
        }
    }

    /// A scheduler over a database of its own.
    struct Site {
        store: Store,
        bell: Bell,
        fake: Fake,
        _folder: TempDir,
    }

    impl Site {
        async fn new(fake: Fake) -> Self {
            let folder = tempfile::tempdir().unwrap();
            Self {
                store: Store::open(&folder.path().join("antilia.db")).await.unwrap(),
                bell: Bell::default(),
                fake,
                _folder: folder,
            }
        }

        async fn add(&self, name: &str, interval_s: u32) -> i64 {
            let monitor = Monitor {
                name: name.into(),
                interval_s,
                ..Monitor::new(Plugins::built_in().get("tcp").unwrap().about())
            };
            self.store.add_monitor(&monitor).await.unwrap()
        }

        /// Changes a monitor as its page does, and rings.
        async fn change(&self, id: i64, set: &'static str) {
            let mut write = self.store.write().await.unwrap();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE monitor SET {set}, revision = revision + 1 WHERE id = ?"
            )))
            .bind(id)
            .execute(&mut *write)
            .await
            .unwrap();
            sqlx::query("UPDATE monitor_state SET next_check_at = 0 WHERE monitor_id = ?")
                .bind(id)
                .execute(&mut *write)
                .await
                .unwrap();
            write.commit().await.unwrap();
            self.bell.monitors_changed();
        }

        fn start(&self, at_once: usize) -> JoinHandle<()> {
            let scheduler = Scheduler::new(self.store.clone(), self.bell.clone(), self.fake.clone(), at_once);
            tokio::spawn(scheduler.run())
        }
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        let wait = async {
            while !done() {
                sleep(Duration::from_millis(10)).await;
            }
        };
        assert!(timeout(Duration::from_secs(10), wait).await.is_ok(), "{what}");
    }

    #[tokio::test]
    async fn checks_run_together_up_to_the_limit() {
        let site = Site::new(Fake::new(Duration::from_millis(100))).await;
        for _ in 0..10 {
            site.add("a", 3600).await;
        }
        site.start(3);
        until("each is checked", || site.fake.seen.lock().unwrap().ended == 10).await;
        assert_eq!(site.fake.seen.lock().unwrap().most_at_once, 3);
        // Each is planned by now, so none is checked again.
        sleep(Duration::from_millis(1_500)).await;
        assert_eq!(site.fake.count("a"), 10);
        let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM check_result WHERE up")
            .fetch_one(site.store.pool())
            .await
            .unwrap();
        assert_eq!(kept, 10);
        assert_eq!(site.bell.wait_for_changes().await.monitors.len(), 10);
    }

    #[tokio::test]
    async fn a_monitor_is_never_checked_twice_at_once() {
        let site = Site::new(Fake::new(Duration::from_millis(1_500))).await;
        let id = site.add("slow", 1).await;
        site.start(5);
        until("it is checked", || site.fake.count("slow") == 1).await;
        // Due again while it is checked.
        site.change(id, "name = 'changed'").await;
        until("it is checked again", || site.fake.count("changed") == 2).await;
        assert!(!site.fake.seen.lock().unwrap().twice_at_once);
    }

    #[tokio::test]
    async fn a_change_during_a_check_is_checked_too() {
        let site = Site::new(Fake::new(Duration::from_millis(500))).await;
        let id = site.add("before", 3600).await;
        site.start(5);
        until("it is checked", || site.fake.count("before") == 1).await;
        site.change(id, "name = 'after'").await;
        until("it is checked again", || site.fake.count("after") == 1).await;
    }

    #[tokio::test]
    async fn a_job_that_reports_is_planned_and_not_asked() {
        let site = Site::new(Fake::default()).await;
        let job = Monitor {
            name: "job".into(),
            report_key: Some("key".into()),
            ..Monitor::new(Plugins::built_in().get("report").unwrap().about())
        };
        let id = site.store.add_monitor(&job).await.unwrap();
        site.start(5);
        let planned = async {
            while site.store.planned().await.unwrap()[0].next_check_at <= now() {
                sleep(Duration::from_millis(10)).await;
            }
        };
        assert!(timeout(Duration::from_secs(10), planned).await.is_ok());

        sqlx::query("UPDATE monitor_state SET next_check_at = 1 WHERE monitor_id = ?")
            .bind(id)
            .execute(site.store.pool())
            .await
            .unwrap();
        site.bell.monitors_changed();
        let planned = async {
            while site.store.planned().await.unwrap()[0].next_check_at <= now() {
                sleep(Duration::from_millis(10)).await;
            }
        };
        assert!(timeout(Duration::from_secs(10), planned).await.is_ok());
        assert_eq!(site.fake.count("job"), 0);
    }

    #[tokio::test]
    async fn added_changed_paused_and_deleted_monitors_are_followed() {
        let site = Site::new(Fake::new(Duration::ZERO)).await;
        site.start(5);
        sleep(Duration::from_millis(100)).await;

        let id = site.add("new", 3600).await;
        site.bell.monitors_changed();
        until("the added one is checked", || site.fake.count("new") == 1).await;

        site.change(id, "name = 'often', interval_s = 1").await;
        until("the changed one is checked often", || site.fake.count("often") >= 2).await;

        site.change(id, "name = 'paused', paused = 1").await;
        sleep(Duration::from_millis(2_500)).await;
        assert_eq!(site.fake.count("paused"), 0);

        site.change(id, "name = 'resumed', paused = 0").await;
        until("the resumed one is checked", || site.fake.count("resumed") >= 1).await;

        sqlx::query("DELETE FROM monitor WHERE id = ?")
            .bind(id)
            .execute(site.store.pool())
            .await
            .unwrap();
        site.bell.monitors_changed();
        // The check that may run now ends.
        sleep(Duration::from_millis(200)).await;
        let before = site.fake.count("resumed");
        sleep(Duration::from_millis(2_500)).await;
        assert_eq!(site.fake.count("resumed"), before);
    }

    #[tokio::test]
    async fn a_stop_drops_the_checks_which_are_made_again_at_the_start() {
        let site = Site::new(Fake::new(Duration::from_millis(500))).await;
        site.add("a", 3600).await;
        let scheduler = site.start(5);
        until("it is checked", || site.fake.count("a") == 1).await;
        scheduler.abort();
        assert!(scheduler.await.unwrap_err().is_cancelled());
        until("the check is dropped", || {
            site.fake.seen.lock().unwrap().running.is_empty()
        })
        .await;
        assert_eq!(site.fake.seen.lock().unwrap().ended, 0);

        site.start(5);
        until("it is checked to its end", || site.fake.seen.lock().unwrap().ended == 1).await;
    }

    #[tokio::test]
    async fn a_check_that_breaks_neither_stops_the_others_nor_runs_on_and_on() {
        let site = Site::new(Fake::new(Duration::ZERO)).await;
        site.add("broken", 1).await;
        site.add("whole", 1).await;
        site.start(1);
        until("the other goes on", || site.fake.count("whole") >= 3).await;
        assert_eq!(site.fake.count("broken"), 1);
    }

    #[tokio::test]
    async fn a_monitor_that_cannot_be_checked_has_no_result_and_is_tried_again() {
        let site = Site::new(Fake::new(Duration::ZERO)).await;
        let id = site.add("blind", 1).await;
        site.start(1);
        until("it is tried again", || site.fake.count("blind") >= 3).await;
        let known = site.store.state(id).await.unwrap().unwrap();
        assert!(known.cannot_check_in_row >= 2, "{known:?}");
        assert_eq!(known.cannot_check.as_deref(), Some("as the test wants"));
        assert_eq!((known.up, known.failures_in_row), (None, 0));
        let states = site.store.states(None, now()).await.unwrap();
        assert_eq!(states[&id], crate::state::State::CannotCheck);

        site.change(id, "name = 'seen'").await;
        until("it is checked", || {
            site.fake.seen.lock().unwrap().ended > 3 && site.fake.count("seen") >= 2
        })
        .await;
        let known = site.store.state(id).await.unwrap().unwrap();
        assert_eq!(
            (known.up, known.cannot_check, known.cannot_check_in_row),
            (Some(true), None, 0)
        );
    }
}
