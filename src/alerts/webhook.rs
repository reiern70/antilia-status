//! An alert as a signed POST of JSON. Issue #14.

use crate::alerts::{Alert, Channel};
use crate::checks::Checker;

/// Sends `alert` once, within a time limit of its own. The error is in plain words, without the secret.
pub async fn send(_checker: &Checker, _channel: &Channel, _alert: &Alert) -> Result<(), String> {
    Err("Webhooks are not called yet.".into())
}
