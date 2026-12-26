//! An alert as an email over SMTP. Issue #13.

use crate::alerts::{Alert, Channel};
use crate::store::Store;

/// Sends `alert` once. The error is in plain words, without the password.
pub async fn send(_store: &Store, _channel: &Channel, _alert: &Alert) -> Result<(), String> {
    Err("Emails are not sent yet.".into())
}
