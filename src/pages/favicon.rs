//! The icon of a browser's tab: the bars of a status page, one of them short.

use bails::{Answer, Resource, ResourceContext, Result};

/// Where it is mounted. `base.html` names it.
pub const PATH: &str = "/favicon.svg";

/// The icon, for anyone: the public page and the one to sign in have it too.
pub struct Favicon;

impl Resource for Favicon {
    type Params = ();

    async fn respond(_params: (), _cx: &ResourceContext<'_>) -> Result<Answer> {
        // Its address stays the same when it changes, so it is not kept for longer than a day.
        Ok(Answer::bytes("image/svg+xml", &include_bytes!("favicon.svg")[..]).cache_control("public, max-age=86400"))
    }
}
