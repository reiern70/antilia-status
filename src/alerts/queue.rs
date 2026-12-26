//! The alerts to send, kept in the database until they are sent. Issue #13 owns it, its loop too.
//!
//! An alert that fails is tried again after each of the [`PAUSES`], then given up. An attempt is counted, and the next
//! one set, before it begins: a stop of the program in the middle loses no alert, and one that makes it stop is given
//! up in the end. Only a stop between the sending and its record repeats one, and an email keeps its id then.

use std::collections::HashMap;
use std::time::Duration;

use sqlx::SqliteConnection;
use tokio::task::{Id, JoinSet};
use tokio::time::sleep;

use crate::alerts::{Alert, Channel, ChannelKind, Subject, email, webhook};
use crate::bell::Bell;
use crate::checks::Checker;
use crate::incidents::{Incident, IncidentEvent};
use crate::now;
use crate::store::{Store, Waiting};

/// The minutes from each attempt to the next, about 16 hours in all.
const PAUSES: [i64; 9] = [1, 2, 5, 15, 30, 60, 120, 240, 480];

/// The longest of them, in milliseconds.
const LONGEST_PAUSE: i64 = 480 * 60_000;

/// How many channels are told at once. Each gets one alert at a time.
const AT_ONCE: usize = 8;

/// The longest the loop waits to look again, as the clock may be set meanwhile.
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// How long the loop leaves a database that failed alone.
const AFTER_AN_ERROR: Duration = Duration::from_secs(5);

/// Writes an alert of `event` for each enabled channel, and gives how many it wrote. `incidents::follow` calls it within
/// its transaction. That it closed is for the channels told that it opened: those that will be, and those that may have
/// been by an attempt that failed.
pub async fn add(write: &mut SqliteConnection, incident_id: i64, event: IncidentEvent) -> Result<u64, sqlx::Error> {
    add_of(write, Some(incident_id), None, event).await
}

/// As [`add`], of a time in which a monitor could not be checked.
pub async fn add_blind(write: &mut SqliteConnection, blind_id: i64, event: IncidentEvent) -> Result<u64, sqlx::Error> {
    add_of(write, None, Some(blind_id), event).await
}

/// One of the two ids is given.
async fn add_of(
    write: &mut SqliteConnection,
    incident_id: Option<i64>,
    blind_id: Option<i64>,
    event: IncidentEvent,
) -> Result<u64, sqlx::Error> {
    let added = sqlx::query(
        "INSERT INTO delivery (channel_id, incident_id, blind_id, event, next_attempt_at)
         SELECT id, ?1, ?2, ?3, ?4 FROM channel
         WHERE enabled AND (?3 = 'opened' OR EXISTS (
             SELECT 1 FROM delivery o
             WHERE o.channel_id = channel.id AND o.incident_id IS ?1 AND o.blind_id IS ?2 AND o.event = 'opened'
               AND (o.attempts > 0 OR o.next_attempt_at IS NOT NULL)))
         ON CONFLICT DO NOTHING",
    )
    .bind(incident_id)
    .bind(blind_id)
    .bind(event)
    .bind(now())
    .execute(write)
    .await?;
    Ok(added.rows_affected())
}

/// Gives up the alerts of the incident that wait, for the reason `why`.
pub async fn give_up(write: &mut SqliteConnection, incident_id: i64, why: &str) -> Result<(), sqlx::Error> {
    give_up_of(write, Some(incident_id), None, why).await
}

/// As [`give_up`], of a time in which a monitor could not be checked.
pub async fn give_up_blind(write: &mut SqliteConnection, blind_id: i64, why: &str) -> Result<(), sqlx::Error> {
    give_up_of(write, None, Some(blind_id), why).await
}

async fn give_up_of(
    write: &mut SqliteConnection,
    incident_id: Option<i64>,
    blind_id: Option<i64>,
    why: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE delivery SET next_attempt_at = NULL, last_error = ?
         WHERE incident_id IS ? AND blind_id IS ? AND next_attempt_at IS NOT NULL",
    )
    .bind(why)
    .bind(incident_id)
    .bind(blind_id)
    .execute(write)
    .await?;
    Ok(())
}

/// An alert that tries a channel.
pub fn test_alert() -> Alert {
    Alert {
        event: IncidentEvent::Opened,
        subject: Subject::Incident(Incident {
            id: 0,
            monitor_id: None,
            title: "Test".into(),
            reason: None,
            by_hand: true,
            public: false,
            opened_at: now(),
            closed_at: None,
        }),
        monitor: None,
        test: true,
        link: None,
    }
}

/// Sends `alert` to `channel` once, now. The error is in plain words, for the administrator.
pub async fn send_now(store: &Store, checker: &Checker, channel: &Channel, alert: &Alert) -> Result<(), String> {
    match channel.kind {
        ChannelKind::Email => email::send(store, channel, alert).await,
        ChannelKind::Webhook => webhook::send(checker, channel, alert).await,
    }
}

/// Sends the alerts that wait, and again those that failed, without end. Their links begin with `origin`, the address
/// of the site without a slash at its end, as `https://status.example.com`.
pub async fn send_alerts(store: Store, checker: Checker, bell: Bell, origin: String) {
    let mut sending = JoinSet::new();
    // The channel each task tells.
    let mut busy = HashMap::new();
    loop {
        let wait = match begin_due(&store, &checker, &bell, &origin, &mut sending, &mut busy).await {
            Ok(wait) => wait,
            Err(error) => {
                tracing::error!("the alerts that wait could not be read: {error}");
                AFTER_AN_ERROR
            }
        };
        tokio::select! {
            Some(ended) = sending.join_next_with_id() => {
                let id = match ended {
                    Ok((id, ())) => id,
                    Err(error) => {
                        tracing::error!("an alert's task failed: {error}");
                        error.id()
                    }
                };
                busy.remove(&id);
            }
            () = bell.wait_for_alerts() => {}
            () = sleep(wait) => {}
        }
    }
}

/// Begins to send the first alert that is due of each channel that is not busy; gives how long to wait for the next.
async fn begin_due(
    store: &Store,
    checker: &Checker,
    bell: &Bell,
    origin: &str,
    sending: &mut JoinSet<()>,
    busy: &mut HashMap<Id, i64>,
) -> Result<Duration, sqlx::Error> {
    let mut wait = LONGEST_WAIT;
    for waiting in store.first_deliveries().await? {
        // When a task ends, the loop looks again.
        if busy.len() >= AT_ONCE {
            break;
        }
        if busy.values().any(|channel| *channel == waiting.channel_id) {
            continue;
        }
        let left = waiting.next_attempt_at - now();
        // One further away than it is ever set is of a clock that was set back since: it is due.
        if (1..=LONGEST_PAUSE).contains(&left) {
            wait = wait.min(Duration::from_millis(left.unsigned_abs()));
            continue;
        }
        let channel = waiting.channel_id;
        let (attempt, bell) = (
            attempt(store.clone(), checker.clone(), origin.to_owned(), waiting),
            bell.clone(),
        );
        let task = sending.spawn(async move {
            attempt.await;
            // The page of the alerts says what became of it.
            bell.changed();
        });
        busy.insert(task.id(), channel);
    }
    Ok(wait)
}

/// Tries once to send what waits, and records how it went.
async fn attempt(store: Store, checker: Checker, origin: String, waiting: Waiting) {
    let id = waiting.id;
    if let Err(error) = try_attempt(&store, &checker, &origin, waiting).await {
        tracing::error!("alert {id} could not be read or counted: {error}");
        // It is due still: its channel stays busy for a while, so that the loop does not spin.
        sleep(AFTER_AN_ERROR).await;
    }
}

async fn try_attempt(store: &Store, checker: &Checker, origin: &str, waiting: Waiting) -> Result<(), sqlx::Error> {
    let done = usize::try_from(waiting.attempts).unwrap_or(usize::MAX);
    if done > PAUSES.len() {
        let error = "The program stopped while it was sending it.";
        return store.delivery_failed(waiting.id, error, true).await;
    }
    let last = done == PAUSES.len();
    let pause = PAUSES[done.min(PAUSES.len() - 1)];
    // Gone, with its channel or its incident, or given up as the channel was turned off.
    if !store.count_attempt(waiting.id, now() + pause * 60_000).await? {
        return Ok(());
    }
    let Some(channel) = store.channel(waiting.channel_id).await? else {
        return Ok(());
    };
    let Some(mut alert) = store.alert(&waiting).await? else {
        return Ok(());
    };
    alert.link = Some(format!("{origin}{}", alert.subject.path()));
    match send_now(store, checker, &channel, &alert).await {
        Ok(()) => {
            // Until this is recorded the alert would be sent again, so there is nothing better to do than to insist.
            while let Err(error) = store.delivery_sent(waiting.id, now()).await {
                tracing::error!("alert {} was sent, which could not be recorded: {error}", waiting.id);
                sleep(AFTER_AN_ERROR).await;
            }
        }
        Err(error) => {
            tracing::warn!("alert {} failed, attempt {}: {error}", waiting.id, done + 1);
            store.delivery_failed(waiting.id, &error, last).await?;
        }
    }
    Ok(())
}
