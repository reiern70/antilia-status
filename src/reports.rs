//! Monitors that report by themselves: the secret address a job calls when it is done. Issue #18.
//!
//! A report is a good result. The scheduler takes such a monitor when its report is due, and [`late`] says whether it is
//! late, which is a failed one; nothing is asked.
//!
//! The key in the address is a secret, so no error and no log here has it, but for Bails' at the level `debug`.

use std::time::Duration;

use bails::{Answer, Callers, Error, ErrorKind, Resource, ResourceBody, ResourceContext, Result};
use hyper::Method;
use serde::{Deserialize, Serialize};

use crate::bell::Bell;
use crate::checks::CheckResult;
use crate::monitor::Monitor;
use crate::pages;
use crate::store::{Recorded, Store};

/// The random bytes of a key, 128 bits, each written as two digits.
const KEY_BYTES: usize = 16;

/// How much of what a job sends with its report is read, and for how long, so that it can finish sending. None of it is
/// kept.
const BODY_READ: u64 = 1024 * 1024;
const BODY_TIME: Duration = Duration::from_secs(5);

/// A new secret for the address a job calls, for a monitor about to be added.
pub fn new_key() -> String {
    let mut key = [0; KEY_BYTES];
    getrandom::fill(&mut key).expect("the system gives random bytes");
    key.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The path a job calls, for an administrator alone; `full_url` of a page's context makes it whole.
pub fn path(key: &str) -> String {
    format!("/report/{key}")
}

fn is_key(text: &str) -> bool {
    text.len() == 2 * KEY_BYTES && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Serialize, Deserialize)]
pub struct Key {
    key: String,
}

/// What a job calls, by `GET` or `POST`, at `/report/{key}`. Anyone may, without a login: the key is the credential.
pub struct ReportAddress;

impl Resource for ReportAddress {
    type Params = Key;
    const METHODS: &'static [Method] = &[Method::GET, Method::POST];
    const CALLERS: Callers = Callers::Anyone;
    // A job that also sends its log has reported, however long the log is.
    const BODY: ResourceBody = ResourceBody::streamed().limit(u64::MAX).encoded();
    const SEALABLE: bool = false;

    async fn respond(params: Key, cx: &ResourceContext<'_>) -> Result<Answer> {
        let store = pages::store(cx.extension())?;
        let bell = cx.extension::<Bell>().cloned().unwrap_or_default();
        // In a task of its own, which goes on when the job hangs up without waiting for the answer.
        let known = tokio::spawn(async move { receive(&store, &bell, &params.key).await })
            .await
            .map_err(|error| not_taken(&error))?
            .map_err(|error| not_taken(&error))?;
        if !known {
            return Err(Error::new(ErrorKind::NotFound, "no job reports here"));
        }
        if cx.method() == Method::POST {
            let _ = tokio::time::timeout(BODY_TIME, skip_body(cx)).await;
        }
        Ok(Answer::text("OK\n"))
    }
}

/// Logs why a report was not taken, and tells the job to try again. Bails logs an internal error with the path of the
/// request, which holds the key; this one it logs so at the level `debug` alone.
fn not_taken(error: &dyn std::error::Error) -> Error {
    tracing::error!("a report was not taken: {error}");
    Error::new(ErrorKind::Unavailable, "the report was not taken")
}

async fn skip_body(cx: &ResourceContext<'_>) -> Result<()> {
    let mut body = cx.body_stream()?;
    while body.read() < BODY_READ && body.chunk().await?.is_some() {}
    Ok(())
}

/// Takes the report of the job whose address has `key`; `false` when there is none.
pub async fn receive(store: &Store, bell: &Bell, key: &str) -> Result<bool, sqlx::Error> {
    if !is_key(key) {
        return Ok(false);
    }
    // Again when the settings change between reading them and recording the result.
    for _ in 0..3 {
        let Some(monitor) = store.monitor_of_report_key(key).await? else {
            return Ok(false);
        };
        let Some(reported_at) = store.job_reported(&monitor).await? else {
            return Ok(true);
        };
        let result = CheckResult {
            millis: None,
            ..CheckResult::up(reported_at, 0)
        };
        match store.record(&monitor, &result).await? {
            Recorded::Stale => continue,
            recorded @ Recorded::Kept(_) => {
                bell.recorded(monitor.id, recorded);
                return Ok(true);
            }
        }
    }
    Ok(true)
}

/// For the scheduler, when `monitor`, a job that reports, is due: the failure to record if its report is late. One just added, changed or resumed, whose `next_check_at` is 0, is not late: its job has
/// a whole interval from now.
pub async fn late(store: &Store, monitor: &Monitor) -> Result<Option<CheckResult>, sqlx::Error> {
    let late = store.report_late(monitor).await?;
    Ok(late.map(|late| CheckResult::down(late.at, reason(late.reported_at))))
}

fn reason(reported_at: Option<i64>) -> String {
    let last = match reported_at {
        Some(at) => format!("Its last report came on {}.", pages::time(at)),
        None => "It has never reported.".into(),
    };
    format!("The job did not report in time. {last}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_random_and_reads_as_one() {
        let (one, other) = (new_key(), new_key());
        assert!(is_key(&one) && is_key(&other));
        assert_ne!(one, other);
        for wrong in [
            "",
            "key",
            &one[1..],
            &format!("{one}0"),
            &one.replace(|_: char| true, "G"),
        ] {
            assert!(!is_key(wrong), "{wrong}");
        }
    }

    #[test]
    fn the_reason_tells_of_the_last_report() {
        assert_eq!(
            reason(Some(1_800_000_000_000)),
            "The job did not report in time. Its last report came on 2027-01-15 08:00 UTC."
        );
        assert_eq!(reason(None), "The job did not report in time. It has never reported.");
    }
}
