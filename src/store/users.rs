//! The users who may sign in. Issue #16.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};

use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use tokio::sync::Mutex;

use crate::login::SignedIn;
use crate::store::Store;

/// The setting that keeps the hash of the code the first user is made with.
const SETUP_CODE: &str = "setup-code";

/// The stamp of each user's password, in memory, as every request asks for it.
#[derive(Clone, Debug, Default)]
pub(super) struct Stamps {
    of: Arc<RwLock<HashMap<i64, String>>>,
    /// Held while a user is written, so that the stamps change in the order the table does.
    writing: Arc<Mutex<()>>,
}

impl Stamps {
    pub(super) async fn read(pool: &SqlitePool) -> Result<Self, sqlx::Error> {
        let users: Vec<(i64, String)> = sqlx::query_as("SELECT id, password_hash FROM user")
            .fetch_all(pool)
            .await?;
        let of = users.into_iter().map(|(id, hash)| (id, digest(&hash))).collect();
        Ok(Self {
            of: Arc::new(RwLock::new(of)),
            writing: Arc::default(),
        })
    }

    fn set(&self, user: &SignedIn) {
        let mut of = self.of.write().unwrap_or_else(PoisonError::into_inner);
        of.insert(user.id, user.stamp.clone());
    }
}

/// A user who may sign in, with the hash of their password.
#[derive(sqlx::FromRow)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub password_hash: String,
}

impl User {
    /// What the session keeps of the user once the password was found to be that of the hash.
    pub fn signed_in(&self) -> SignedIn {
        SignedIn {
            id: self.id,
            name: self.name.clone(),
            stamp: digest(&self.password_hash),
        }
    }
}

fn digest(text: &str) -> String {
    hex(&Sha256::digest(text))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Store {
    /// Whether `user` is still a user, with the password they signed in with.
    pub fn is_current(&self, user: &SignedIn) -> bool {
        let of = self.stamps.of.read().unwrap_or_else(PoisonError::into_inner);
        of.get(&user.id) == Some(&user.stamp)
    }

    /// Whether anybody may sign in yet.
    pub fn has_users(&self) -> bool {
        let of = self.stamps.of.read().unwrap_or_else(PoisonError::into_inner);
        !of.is_empty()
    }

    /// The user `name`, whatever the case of its letters.
    pub async fn user(&self, name: &str) -> Result<Option<User>, sqlx::Error> {
        sqlx::query_as("SELECT id, name, password_hash FROM user WHERE name = ?")
            .bind(name)
            .fetch_optional(self.pool())
            .await
    }

    /// A new code to make the first user with, in place of the one before; `None` when there is a user.
    pub async fn new_setup_code(&self) -> Result<Option<String>, sqlx::Error> {
        if self.has_users() {
            return Ok(None);
        }
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|error| sqlx::Error::Io(std::io::Error::other(error.to_string())))?;
        let code = hex(&bytes);
        sqlx::query("INSERT INTO setting (name, value) VALUES (?, json_quote(?)) ON CONFLICT DO UPDATE SET value = excluded.value")
            .bind(SETUP_CODE)
            .bind(digest(&code))
            .execute(self.pool())
            .await?;
        Ok(Some(code))
    }

    /// Whether `code` is the one the first user is made with now.
    pub async fn is_setup_code(&self, code: &str) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM setting WHERE name = ? AND value = json_quote(?))")
            .bind(SETUP_CODE)
            .bind(digest(code))
            .fetch_one(self.pool())
            .await
    }

    /// Makes the first user, and spends the `code`; `None` when it is not the code, or there is a user already.
    pub async fn add_first_user(
        &self,
        code: &str,
        name: &str,
        password_hash: &str,
    ) -> Result<Option<SignedIn>, sqlx::Error> {
        let _writing = self.stamps.writing.lock().await;
        let mut write = self.write().await?;
        let spent = sqlx::query("DELETE FROM setting WHERE name = ? AND value = json_quote(?)")
            .bind(SETUP_CODE)
            .bind(digest(code))
            .execute(&mut *write)
            .await?;
        if spent.rows_affected() == 0 {
            return Ok(None);
        }
        let user: Option<User> = sqlx::query_as(
            "INSERT INTO user (name, password_hash, created_at)
             SELECT ?, ?, ? WHERE NOT EXISTS (SELECT 1 FROM user)
             RETURNING id, name, password_hash",
        )
        .bind(name)
        .bind(password_hash)
        .bind(crate::now())
        .fetch_optional(&mut *write)
        .await?;
        write.commit().await?;
        let user = user.map(|user| user.signed_in());
        if let Some(user) = &user {
            self.stamps.set(user);
        }
        Ok(user)
    }

    /// Gives `user` another password, which ends every session begun with the one before; `None` when the password was
    /// changed meanwhile.
    pub async fn change_password(&self, user: &User, password_hash: &str) -> Result<Option<SignedIn>, sqlx::Error> {
        let _writing = self.stamps.writing.lock().await;
        let changed: Option<User> = sqlx::query_as(
            "UPDATE user SET password_hash = ? WHERE id = ? AND password_hash = ?
             RETURNING id, name, password_hash",
        )
        .bind(password_hash)
        .bind(user.id)
        .bind(&user.password_hash)
        .fetch_optional(self.pool())
        .await?;
        let changed = changed.map(|user| user.signed_in());
        if let Some(user) = &changed {
            self.stamps.set(user);
        }
        Ok(changed)
    }
}
