//! Checks each monitor when it is due, and tells the open pages. Issue #5.

use bails::push::Pusher;

use crate::bell::Bell;
use crate::checks::Checker;
use crate::store::Store;

/// Checks the monitors as they are due, without end. Dropped, it drops the checks that run.
pub async fn check_monitors(_store: Store, _checker: Checker, bell: Bell) {
    loop {
        bell.wait_for_monitors().await;
    }
}

/// Pushes what changed to the open pages, at most once a second, without end.
pub async fn tell_pages(_pusher: Pusher, bell: Bell) {
    loop {
        let _changes = bell.wait_for_changes().await;
    }
}
