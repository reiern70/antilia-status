//! Which addresses the program may reach for an administrator, and the connections to them. Issue #4.
//!
//! Every connection of a check or of a webhook is made here, so that a name is resolved once, its addresses judged, and
//! the connection made to an address that was judged.

use std::time::Duration;

use tokio::net::TcpStream;
use url::Host;

/// What the configuration allows. Private, link-local and metadata addresses are refused unless it names them.
#[derive(Clone, Debug, Default)]
pub struct Policy {}

impl Policy {
    /// Connects to `host`, trying the addresses it may. The error is in plain words, for the administrator.
    pub async fn connect(&self, host: &Host, port: u16, _limit: Duration) -> Result<TcpStream, String> {
        Err(format!("{host}, port {port}: no address may be reached yet."))
    }
}
