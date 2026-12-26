//! What the tests share: the program over a database of its own, without its background tasks.

#![allow(dead_code, reason = "each test uses its part")]

use antilia_status::bell::Bell;
use antilia_status::checks::Checker;
use antilia_status::login::{SignedIn, Visit};
use antilia_status::monitor::Monitor;
use antilia_status::plugins::Plugins;
use antilia_status::store::Store;
use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
use bails::Mode;
use bails_test::Tester;
use tempfile::TempDir;

/// The administrator of a [`Site`].
pub const NAME: &str = "ana";
pub const PASSWORD: &str = "correct horse battery";

pub struct Site {
    /// A browser on the site, in which an administrator is signed in.
    pub tester: Tester,
    user: SignedIn,
    pub store: Store,
    pub bell: Bell,
    /// Holds the database, which goes with it.
    folder: TempDir,
}

impl Site {
    pub async fn new() -> Self {
        Self::with(Checker::default()).await
    }

    /// A site whose monitors `checker` checks.
    pub async fn with(checker: Checker) -> Self {
        let (store, folder) = store().await;
        let bell = Bell::default();
        let app = antilia_status::app(store.clone(), bell.clone(), checker)
            .mode(Mode::Development)
            .build();
        // A hash that takes no time, unlike those the program makes.
        let quick = Params::new(8, 1, 1, None).unwrap();
        let hash = Argon2::new(Algorithm::Argon2id, Version::V0x13, quick)
            .hash_password(PASSWORD.as_bytes())
            .unwrap()
            .to_string();
        let code = store.new_setup_code().await.unwrap().unwrap();
        let user = store.add_first_user(&code, NAME, &hash).await.unwrap().unwrap();
        let mut tester = Tester::new(app);
        sign_in(&mut tester, user.clone()).await;
        Self {
            tester,
            user,
            store,
            bell,
            folder,
        }
    }

    /// Another browser on the same site, where nobody is signed in.
    pub fn visitor(&self) -> Tester {
        Tester::new(self.tester.app().clone())
    }

    /// Another browser on the site, in which the same administrator is signed in.
    pub async fn second_browser(&self) -> Tester {
        let mut tester = self.visitor();
        sign_in(&mut tester, self.user.clone()).await;
        tester
    }
}

async fn sign_in(tester: &mut Tester, user: SignedIn) {
    tester
        .change_session(|session| {
            session.renew();
            session.data::<Visit>().user = Some(user);
        })
        .await;
}

/// A new database, in a folder that is deleted when it is dropped.
pub async fn store() -> (Store, TempDir) {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(&folder.path().join("antilia.db")).await.unwrap();
    (store, folder)
}

/// A monitor to add: `name`, of the plugin `kind`, which asks `address`.
pub fn monitor(name: &str, kind: &str, address: &str) -> Monitor {
    let plugins = Plugins::built_in();
    let plugin = plugins.get(kind).unwrap();
    let mut monitor = Monitor::new(plugin.about());
    monitor.name = name.into();
    if !address.is_empty() {
        monitor.settings.set("address", address);
    }
    monitor.address = plugin.address(&monitor.settings);
    monitor
}
