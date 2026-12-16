//! [`SqliteLockProvider`], a [`LockProvider`] that keeps leases in a SQLite table.
//!
//! # Examples
//!
//! ```no_run
//! # async fn run(sqlite: uima_client_sqlite_sqlx::SqliteClient) -> anyhow::Result<()> {
//! use uima_client_sqlite_sqlx::TablePrefix;
//! use uima_lock_sqlite_sqlx::{SqliteLockProvider, migrator};
//!
//! let prefix = TablePrefix::new("locks")?;
//! sqlite.migrate_in(&prefix, migrator()).await?;
//!
//! let (locks, driver) = uima_lock::new(SqliteLockProvider::new(sqlite, &prefix));
//! # Ok(())
//! # }
//! ```

use std::sync::{Arc, LazyLock};

use sqlx::migrate::Migrator;
use uima_client_sqlite_sqlx::{SqliteClient, SqliteContext as _, TablePrefix};
use uima_core::{PortResult, Uuid};
use uima_lock::{Extended, Lease, LockKey, LockProvider, TryAcquire, Ttl};

/// The migrations that make the `uima_locks` table, to run with
/// [`SqliteClient::migrate_in`].
///
/// Running instances of the release before keep working after a later release's
/// migrations, but can't start again.
pub fn migrator() -> &'static Migrator {
    static MIGRATOR: LazyLock<Migrator> = LazyLock::new(|| {
        let mut migrator = sqlx::migrate!("./migrations");
        migrator.dangerous_set_table_name("_uima_lock_migrations");
        migrator
    });
    &MIGRATOR
}

/// A [`LockProvider`] on the `uima_locks` table of a prefix, which [`migrator`]
/// makes.
///
/// Providers with two prefixes keep their keys apart. A lease never let go stays in
/// the table until its key is taken again. Leases expire by SQLite's clock, which
/// is the machine's, to the millisecond.
#[derive(Debug, Clone)]
pub struct SqliteLockProvider {
    sqlite: SqliteClient,
    /// `uima_locks` with its prefix.
    table: Arc<str>,
}

impl SqliteLockProvider {
    /// A provider on `sqlite`, with `prefix`, where [`migrator`] must have run.
    pub fn new(sqlite: SqliteClient, prefix: &TablePrefix) -> Self {
        Self {
            sqlite,
            table: prefix.table("uima_locks").into(),
        }
    }
}

impl LockProvider for SqliteLockProvider {
    async fn try_acquire(&self, key: &LockKey, ttl: Ttl) -> PortResult<TryAcquire> {
        let token = Uuid::now_v7();
        if !query::acquire(self.sqlite.pool(), &self.table, key, token, ttl).await? {
            return Ok(TryAcquire::Busy);
        }
        Ok(TryAcquire::Acquired(Lease {
            key: key.clone(),
            token,
            ttl,
        }))
    }

    async fn extend(&self, leases: &[Lease]) -> PortResult<Vec<Extended>> {
        let mut extended = Vec::with_capacity(leases.len());
        for lease in leases {
            extended.push(
                if query::extend(self.sqlite.pool(), &self.table, lease).await? {
                    Extended::Held
                } else {
                    Extended::Lost
                },
            );
        }
        Ok(extended)
    }

    async fn unlock(&self, lease: &Lease) -> PortResult<()> {
        query::unlock(self.sqlite.pool(), &self.table, lease).await
    }
}

mod query {
    use indoc::formatdoc;
    use sqlx::{AssertSqlSafe, SqliteExecutor};

    use super::*;

    // `table` is a checked prefix and a fixed name, never input.

    /// Now, in microseconds since the Unix epoch by SQLite's clock, which keeps
    /// milliseconds. A statement reads it once, after any wait on another connection's
    /// write.
    const NOW: &str = "CAST(unixepoch('subsec') * 1000000 AS INTEGER)";

    /// Takes `key` for `token` in `table` when it is free or its lease has expired,
    /// giving whether it did.
    pub async fn acquire<'c>(
        e: impl SqliteExecutor<'c>,
        table: &str,
        key: &LockKey,
        token: Uuid,
        ttl: Ttl,
    ) -> PortResult<bool> {
        let taken: Option<Uuid> = sqlx::query_scalar(AssertSqlSafe(formatdoc! {"
            INSERT INTO {table} AS lock (key, token, expires_at)
            VALUES (?1, ?2, {NOW} + ?3)
            ON CONFLICT (key) DO UPDATE
              SET token = excluded.token, expires_at = excluded.expires_at
              WHERE lock.expires_at <= {NOW}
            RETURNING token
        "}))
        .bind(key.as_str())
        .bind(token)
        .bind(micros(ttl))
        .fetch_optional(e)
        .await
        .sqlite_context(format!("failed to acquire the lock {key}"))?;
        Ok(taken.is_some())
    }

    /// Extends `lease` by its own ttl if it is still held in `table`, giving whether it
    /// did.
    pub async fn extend<'c>(
        e: impl SqliteExecutor<'c>,
        table: &str,
        lease: &Lease,
    ) -> PortResult<bool> {
        let held: Option<Uuid> = sqlx::query_scalar(AssertSqlSafe(formatdoc! {"
            UPDATE {table}
            SET expires_at = {NOW} + ?3
            WHERE key = ?1 AND token = ?2 AND expires_at > {NOW}
            RETURNING token
        "}))
        .bind(lease.key.as_str())
        .bind(lease.token)
        .bind(micros(lease.ttl))
        .fetch_optional(e)
        .await
        .sqlite_context(format!("failed to extend the lock {}", lease.key))?;
        Ok(held.is_some())
    }

    /// Lets `lease` go in `table`, if it is still the key's.
    pub async fn unlock<'c>(
        e: impl SqliteExecutor<'c>,
        table: &str,
        lease: &Lease,
    ) -> PortResult<()> {
        sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE key = ?1 AND token = ?2"
        )))
        .bind(lease.key.as_str())
        .bind(lease.token)
        .execute(e)
        .await
        .sqlite_context(format!("failed to unlock the lock {}", lease.key))?;
        Ok(())
    }

    /// `ttl` in whole microseconds, as `expires_at` keeps them.
    fn micros(ttl: Ttl) -> i64 {
        i64::try_from(ttl.get().as_micros())
            .expect("a ttl of at most a year fits in i64 microseconds")
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use uima_client_sqlite_sqlx::testing::TestSqlite;
    use uima_lock::contract;
    use uima_migrations_lock::check_migrations_lock;
    use uima_testing::{assert, check};

    use super::*;

    #[tokio::test]
    async fn migrations_are_locked() {
        check_migrations_lock(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations")).await;
    }

    #[tokio::test]
    async fn it_passes_the_contract() {
        let app = sqlx::migrate!("./testdata/app-migrations");
        let sqlite = TestSqlite::new(&Migrator::DEFAULT).await;
        let prefix = TablePrefix::new("locks").unwrap();
        contract::run_all(async || {
            let sqlite = sqlite.isolated().await;
            // Beside another migrator's, as two crates share a prefix.
            sqlite.migrate_in(&prefix, &app).await.unwrap();
            sqlite.migrate_in(&prefix, migrator()).await.unwrap();
            SqliteLockProvider::new(sqlite, &prefix)
        })
        .await;

        let sqlite = sqlite.isolated().await;
        providers_with_two_prefixes_keep_their_keys_apart(&sqlite).await;
    }

    async fn providers_with_two_prefixes_keep_their_keys_apart(sqlite: &SqliteClient) {
        let (jobs, mail) = (
            TablePrefix::new("jobs").unwrap(),
            TablePrefix::new("mail").unwrap(),
        );
        for prefix in [&jobs, &mail] {
            sqlite.migrate_in(prefix, migrator()).await.unwrap();
        }
        let key = LockKey::new("nightly").unwrap();
        let ttl = Ttl::new(Duration::from_secs(60)).unwrap();

        let mut held = Vec::new();
        for prefix in [&jobs, &mail] {
            let provider = SqliteLockProvider::new(sqlite.clone(), prefix);
            let acquired = provider.try_acquire(&key, ttl).await;
            assert!(let Ok(TryAcquire::Acquired(lease)) = acquired, "{prefix}");
            held.push((provider, lease));
        }
        for (provider, lease) in &held {
            let extended = provider.extend(std::slice::from_ref(lease)).await;
            check!(extended.unwrap() == [Extended::Held]);
        }
        for (provider, lease) in &held {
            provider.unlock(lease).await.unwrap();
            let acquired = provider.try_acquire(&key, ttl).await;
            check!(let Ok(TryAcquire::Acquired(_)) = acquired);
        }
    }
}
