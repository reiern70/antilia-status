//! Checks each monitor when it is due, and tells the open pages.

use std::sync::Arc;
use std::time::Duration;

use bails::push::{Push, Pusher, TopicOf};
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::sleep;

use crate::check::Checker;
use crate::store::{Store, now};

/// The most checks that run at once.
const CHECKS_AT_ONCE: usize = 20;

/// The longest the scheduler sleeps, so that a clock that was set does not hold it.
const LONGEST_SLEEP: Duration = Duration::from_secs(60);

/// How long it waits after the database failed.
const AFTER_FAILURE: Duration = Duration::from_secs(5);

/// The least time between two pushes: each has every open dashboard ask for the monitors again.
const BETWEEN_PUSHES: Duration = Duration::from_secs(1);

/// What the pages showing the monitors subscribe to: something changed.
pub const MONITORS: TopicOf<()> = TopicOf::new("monitors");

/// Tells the background tasks that the monitors changed. Clones tell the same tasks.
#[derive(Clone, Debug, Default)]
pub struct Bell(Arc<Bells>);

#[derive(Debug, Default)]
struct Bells {
    due: Notify,
    changed: Notify,
}

impl Bell {
    /// A monitor was added, changed or deleted: it may be due, and the pages show it.
    pub fn ring(&self) {
        self.0.due.notify_one();
        self.0.changed.notify_one();
    }
}

/// Checks the monitors as they are due, without end. Dropped, it drops the checks that run.
pub async fn check_monitors(store: Store, checker: Checker, bell: Bell) {
    let mut running = JoinSet::new();
    loop {
        let wait = match start_due(&store, &checker, &bell, &mut running).await {
            Ok(wait) => wait,
            Err(error) => {
                tracing::error!(%error, "the monitors that are due could not be read");
                AFTER_FAILURE
            }
        };
        tokio::select! {
            () = sleep(wait) => {}
            () = bell.0.due.notified() => {}
            Some(ended) = running.join_next() => {
                if let Err(error) = ended {
                    tracing::error!(%error, "a check failed to run");
                }
            }
        }
    }
}

/// Starts the checks that are due, as far as there is room, and says how long until the next.
async fn start_due(
    store: &Store,
    checker: &Checker,
    bell: &Bell,
    running: &mut JoinSet<()>,
) -> Result<Duration, sqlx::Error> {
    let room = CHECKS_AT_ONCE - running.len();
    if room == 0 {
        // The end of a check wakes the scheduler.
        return Ok(LONGEST_SLEEP);
    }
    for monitor in store.take_due(now(), room).await? {
        let (store, checker, bell) = (store.clone(), checker.clone(), bell.clone());
        running.spawn(async move {
            let at = now();
            let outcome = checker.check(&monitor).await;
            match store.record(&monitor, at, &outcome).await {
                Ok(true) => bell.0.changed.notify_one(),
                Ok(false) => {}
                Err(error) => tracing::error!(%error, monitor = monitor.id, "a check could not be kept"),
            }
        });
    }
    let next = store.next_due().await?;
    let until = next.map_or(LONGEST_SLEEP, |next| {
        Duration::from_millis(u64::try_from(next - now()).unwrap_or(0))
    });
    Ok(until.min(LONGEST_SLEEP))
}

/// Pushes to the open pages when the monitors changed, without end.
pub async fn tell_pages(pusher: Pusher, bell: Bell) {
    loop {
        bell.0.changed.notified().await;
        match Push::new().fire_of(MONITORS, &()) {
            Ok(push) => pusher.send(MONITORS, push),
            Err(error) => tracing::error!(%error, "the pages could not be told of a change"),
        }
        sleep(BETWEEN_PUSHES).await;
    }
}

/// Deletes what is too old to keep, once an hour, without end.
pub async fn forget_old(store: Store) {
    loop {
        if let Err(error) = store.forget_old(now()).await {
            tracing::error!(%error, "the old checks could not be deleted");
        }
        sleep(Duration::from_secs(60 * 60)).await;
    }
}
