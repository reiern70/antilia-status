//! Who is signed in, and what is open to whoever is not. Issue #16.
//!
//! Everything is closed but what [`Rule`] names: a page or a resource added later needs a sign-in until it says so there.
//! The rule is asked at each request, each event and each check of a page's connection for pushes, so a session that is
//! no longer good stops at once, and the pushes to its open pages within half a minute.
//!
//! An open dashboard makes requests by itself, so its session never idles out: it ends 12 hours after the sign-in,
//! whatever happens (Bails' `session_absolute_timeout`), when its user signs out, or when the password changes. A
//! session without an open page ends after 30 minutes.
//!
//! The first administrator is made at `/sign-in` with a code that only who reads the files of the program knows
//! ([`offer_setup`]).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::net::{IpAddr, Ipv6Addr};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use bails::access::{Access, AccessContext, AccessRule};
use bails::app::{ClientAddress, PeerAddress};
use bails::sign_in::{SignInAttempt, SignInLimit};
use bails::{Error, ErrorKind, EventContext, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use crate::pages::favicon;
use crate::pages::status::StatusPage;
use crate::store::Store;

/// The fewest characters of a new password.
pub const MIN_PASSWORD: usize = 12;
/// The most characters of a password: enough for any, and few enough to hash.
pub const MAX_PASSWORD: usize = 1024;
/// The most characters of a user's name.
pub const MAX_NAME: usize = 64;

/// Where the address a job calls is mounted.
pub const REPORT: &str = "/report/{key}";

/// What the session keeps of a visitor.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Visit {
    pub user: Option<SignedIn>,
}

/// Who signed in, with which password.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedIn {
    pub id: i64,
    pub name: String,
    /// The [stamp](crate::store::Store::is_current) of the password, which another password does not have.
    pub stamp: String,
}

/// Closes everything but the public status page and the page to sign in.
pub struct Rule;

impl Rule {
    fn signed_in(cx: &AccessContext<'_>) -> Access {
        let (Ok(visit), Some(store)) = (cx.session::<Visit>(), cx.extension::<Store>()) else {
            return Access::Deny;
        };
        Access::for_user(visit.user.as_ref().is_some_and(|user| store.is_current(user)), || true)
    }
}

impl AccessRule for Rule {
    type Need = ();

    fn page(&self, cx: &AccessContext<'_>) -> Access {
        if cx.is_sign_in_page() || cx.is::<StatusPage>() {
            Access::Allow
        } else {
            Self::signed_in(cx)
        }
    }

    /// Open are only the icon of the pages, and the address a job calls (issue #18), whose key is its login. Bails' own
    /// assets are not asked for.
    fn resource(&self, cx: &AccessContext<'_>) -> Access {
        if cx.route() == REPORT || cx.route() == favicon::PATH {
            Access::Allow
        } else {
            Self::signed_in(cx)
        }
    }
}

/// What the forms that take a password share: the limit on the attempts, and on the hashes made at once, each of which
/// takes 19 MiB for a while.
#[derive(Clone, Debug)]
pub struct Login {
    limit: SignInLimit,
    hashing: Arc<Semaphore>,
}

impl Default for Login {
    fn default() -> Self {
        Self {
            limit: SignInLimit::new(5, Duration::from_secs(15 * 60)),
            hashing: Arc::new(Semaphore::new(2)),
        }
    }
}

/// The hash of a password nobody has.
static NOBODY: LazyLock<String> = LazyLock::new(|| hash_of("nobody has this one").unwrap_or_default());

fn hash_of(password: &str) -> Option<String> {
    let hash = Argon2::default().hash_password(password.as_bytes()).ok()?;
    Some(hash.to_string())
}

impl Login {
    /// The one a handler finds with `cx.extension()`.
    pub fn of(cx: &EventContext<'_>) -> Result<Self> {
        cx.extension::<Self>()
            .cloned()
            .ok_or_else(|| Error::new(ErrorKind::Internal, "the application has no login"))
    }

    /// Counts an attempt to give the password of `name`; `None` after too many, whose password is not to be looked at.
    pub fn attempt(&self, name: &str, cx: &EventContext<'_>) -> Option<SignInAttempt> {
        let client = cx
            .extension::<ClientAddress>()
            .map(|client| client.0)
            .or_else(|| cx.extension::<PeerAddress>().map(|peer| peer.0.ip()));
        self.limit.begin(client.map(site), name)
    }

    /// Whether `password` is the one `hash` was made of. Without a hash, for a user there is not, it is `false` after
    /// as long.
    pub async fn verify(&self, password: String, hash: Option<String>) -> Result<bool> {
        self.slowly(move || {
            let known = hash.is_some();
            let hash = hash.unwrap_or_else(|| NOBODY.clone());
            let right = PasswordHash::new(&hash)
                .is_ok_and(|hash| Argon2::default().verify_password(password.as_bytes(), &hash).is_ok());
            right && known
        })
        .await
    }

    /// The hash to keep of `password`.
    pub async fn hash(&self, password: String) -> Result<String> {
        self.slowly(move || hash_of(&password))
            .await?
            .ok_or_else(|| Error::new(ErrorKind::Internal, "the password could not be hashed"))
    }

    /// Runs `work` where it holds up no request, when it is its turn.
    async fn slowly<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
        let turn = self.hashing.clone().acquire_owned().await;
        let turn = turn.map_err(|error| Error::internal("no turn to hash a password", error))?;
        tokio::task::spawn_blocking(move || {
            // Held to the end, even when the request is given up meanwhile.
            let _turn = turn;
            work()
        })
        .await
        .map_err(|error| Error::internal("hashing a password failed", error))
    }
}

/// What the attempts of `client` count by: an IPv6 address by its first 48 bits, as whoever is given that much has 65,536
/// of the networks of 64 bits Bails tells apart, and could keep the turns to hash taken.
fn site(client: IpAddr) -> IpAddr {
    match client.to_canonical() {
        IpAddr::V6(address) => IpAddr::V6(Ipv6Addr::from_bits(address.to_bits() & (u128::MAX << 80))),
        address => address,
    }
}

/// While there is no administrator, writes a new code to make one with into a file next to the `database`, which only
/// the program's user may read, and gives the file's path, for the log: the code itself is not to be logged. Once there
/// is one, deletes the file, whose code is worth nothing by then.
pub async fn offer_setup(store: &Store, database: &Path) -> Result<Option<PathBuf>> {
    let mut file = database.as_os_str().to_owned();
    file.push(".setup-code");
    let file = PathBuf::from(file);
    let failed = |error| Error::internal("the file of the setup code failed", error);
    match fs::remove_file(&file) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(failed(error)),
        _ => {}
    }
    let Some(code) = store.new_setup_code().await.map_err(crate::pages::database)? else {
        return Ok(None);
    };
    // A new file, never one that somebody else put there, or a link.
    let mut written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)
        .map_err(failed)?;
    writeln!(written, "{code}").map_err(failed)?;
    Ok(Some(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ipv6_address_counts_with_all_of_its_site() {
        for (client, counted) in [
            ("2001:db8:1:2::3", "2001:db8:1::"),
            ("2001:db8:1:ffff::3", "2001:db8:1::"),
            ("2001:db8:2:2::3", "2001:db8:2::"),
            ("192.0.2.7", "192.0.2.7"),
            ("::ffff:192.0.2.7", "192.0.2.7"),
        ] {
            assert_eq!(site(client.parse().unwrap()), counted.parse::<IpAddr>().unwrap());
        }
    }
}
