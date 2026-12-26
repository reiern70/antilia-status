//! What the tests share: the program over a database of its own, without its background tasks.

#![allow(dead_code, reason = "each test uses its part")]

use antilia_status::bell::Bell;
use antilia_status::checks::Checker;
use antilia_status::monitor::{Kind, Monitor};
use antilia_status::store::Store;
use bails::Mode;
use bails_test::Tester;
use tempfile::TempDir;

pub struct Site {
    /// A browser on the site, in which an administrator is signed in, once there is a login.
    pub tester: Tester,
    pub store: Store,
    pub bell: Bell,
    /// Holds the database, which goes with it.
    folder: TempDir,
}

impl Site {
    pub async fn new() -> Self {
        let (store, folder) = store().await;
        let bell = Bell::default();
        let app = antilia_status::app(store.clone(), bell.clone(), Checker::default())
            .mode(Mode::Development)
            .build();
        Self {
            tester: Tester::new(app),
            store,
            bell,
            folder,
        }
    }

    /// Another browser on the same site, where nobody is signed in.
    pub fn visitor(&self) -> Tester {
        Tester::new(self.tester.app().clone())
    }
}

/// A new database, in a folder that is deleted when it is dropped.
pub async fn store() -> (Store, TempDir) {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(&folder.path().join("antilia.db")).await.unwrap();
    (store, folder)
}

/// A monitor to add: `name`, which asks `address`.
pub fn monitor(name: &str, kind: Kind, address: &str) -> Monitor {
    Monitor {
        name: name.into(),
        address: address.into(),
        ..Monitor::new(kind)
    }
}
