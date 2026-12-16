//! [`PostgresLockProvider`], a [`LockProvider`] that keeps leases in a Postgres
//! table.
//!
//! # Examples
//!
//! ```no_run
//! # async fn run(postgres: uima_client_postgres_sqlx::PostgresClient) -> anyhow::Result<()> {
//! use uima_client_postgres_sqlx::Schema;
//! use uima_lock_postgres_sqlx::{PostgresLockProvider, migrator};
//!
//! let schema = Schema::new("locks")?;
//! postgres.migrate_in(&schema, migrator()).await?;
//!
//! let (locks, driver) = uima_lock::new(PostgresLockProvider::new(postgres, &schema));
//! # Ok(())
//! # }
//! ```

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use sqlx::migrate::Migrator;
use uima_client_postgres_sqlx::{PgContext as _, PostgresClient, Schema};
use uima_core::{PortResult, Uuid};
use uima_lock::{Extended, Lease, LockKey, LockProvider, TryAcquire, Ttl};

/// The migrations that make the `uima_locks` table, to run with
/// [`PostgresClient::migrate_in`].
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

/// A [`LockProvider`] on the `uima_locks` table of a schema, which [`migrator`]
/// makes.
///
/// Providers in two schemas keep their keys apart. A lease never let go stays in
/// the table until its key is taken again.
#[derive(Debug, Clone)]
pub struct PostgresLockProvider {
    postgres: PostgresClient,
    /// `uima_locks` in its schema.
    table: Arc<str>,
}

impl PostgresLockProvider {
    /// A provider on `postgres`, in `schema`, where [`migrator`] must have run.
    pub fn new(postgres: PostgresClient, schema: &Schema) -> Self {
        Self {
            postgres,
            table: schema.table("uima_locks").into(),
        }
    }
}

impl LockProvider for PostgresLockProvider {
    async fn try_acquire(&self, key: &LockKey, ttl: Ttl) -> PortResult<TryAcquire> {
        let token = Uuid::now_v7();
        if !query::acquire(self.postgres.pool(), &self.table, key, token, ttl).await? {
            return Ok(TryAcquire::Busy);
        }
        Ok(TryAcquire::Acquired(Lease {
            key: key.clone(),
            token,
            ttl,
        }))
    }

    async fn extend(&self, leases: &[Lease]) -> PortResult<Vec<Extended>> {
        let held = query::extend(self.postgres.pool(), &self.table, leases).await?;
        let extended = leases
            .iter()
            .map(|lease| {
                if held.contains(&lease.token) {
                    Extended::Held
                } else {
                    Extended::Lost
                }
            })
            .collect();
        Ok(extended)
    }

    async fn unlock(&self, lease: &Lease) -> PortResult<()> {
        query::unlock(self.postgres.pool(), &self.table, lease).await
    }
}

mod query {
    use indoc::formatdoc;
    use sqlx::{AssertSqlSafe, PgExecutor};

    use super::*;

    // `table` is a quoted schema and a fixed name, never input.

    /// Takes `key` for `token` in `table` when it is free or its lease has expired,
    /// giving whether it did.
    pub async fn acquire<'c>(
        e: impl PgExecutor<'c>,
        table: &str,
        key: &LockKey,
        token: Uuid,
        ttl: Ttl,
    ) -> PortResult<bool> {
        // The check's `clock_timestamp()` is after any wait on another acquiring the same key. The
        // new expiry may start before that wait, leaving the lease at most that much shorter.
        let taken: Option<Uuid> = sqlx::query_scalar(AssertSqlSafe(formatdoc! {"
            INSERT INTO {table} AS lock (key, token, expires_at)
            VALUES ($1, $2, clock_timestamp() + $3 * interval '1 microsecond')
            ON CONFLICT (key) DO UPDATE
              SET token = excluded.token, expires_at = excluded.expires_at
              WHERE lock.expires_at <= clock_timestamp()
            RETURNING token
        "}))
        .bind(key.as_str())
        .bind(token)
        .bind(micros(ttl))
        .fetch_optional(e)
        .await
        .pg_context(format!("failed to acquire the lock {key}"))?;
        Ok(taken.is_some())
    }

    /// Extends each of `leases` still held in `table` by its own ttl, giving the tokens
    /// of those it did.
    pub async fn extend<'c>(
        e: impl PgExecutor<'c>,
        table: &str,
        leases: &[Lease],
    ) -> PortResult<HashSet<Uuid>> {
        let keys: Vec<&str> = leases.iter().map(|lease| lease.key.as_str()).collect();
        let tokens: Vec<Uuid> = leases.iter().map(|lease| lease.token).collect();
        let ttls: Vec<i64> = leases.iter().map(|lease| micros(lease.ttl)).collect();

        let held: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(formatdoc! {"
            UPDATE {table} AS lock
            SET expires_at = clock_timestamp() + lease.ttl * interval '1 microsecond'
            FROM unnest($1::text[], $2::uuid[], $3::int8[]) AS lease (key, token, ttl)
            WHERE lock.key = lease.key AND lock.token = lease.token
              AND lock.expires_at > clock_timestamp()
            RETURNING lock.token
        "}))
        .bind(keys)
        .bind(tokens)
        .bind(ttls)
        .fetch_all(e)
        .await
        .pg_context(format!("failed to extend {} locks", leases.len()))?;

        Ok(held.into_iter().collect())
    }

    /// Lets `lease` go in `table`, if it is still the key's.
    pub async fn unlock<'c>(e: impl PgExecutor<'c>, table: &str, lease: &Lease) -> PortResult<()> {
        sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE key = $1 AND token = $2"
        )))
        .bind(lease.key.as_str())
        .bind(lease.token)
        .execute(e)
        .await
        .pg_context(format!("failed to unlock the lock {}", lease.key))?;
        Ok(())
    }

    /// `ttl` in whole microseconds, the finest an `interval` keeps.
    fn micros(ttl: Ttl) -> i64 {
        i64::try_from(ttl.get().as_micros())
            .expect("a ttl of at most a year fits in i64 microseconds")
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use uima_client_postgres_sqlx::testing::TestPostgres;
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
        // Beside another migrator's, as two crates share a schema.
        let app = sqlx::migrate!("./testdata/app-migrations");
        let postgres = TestPostgres::start(&app).await;
        let schema = Schema::new("locks").unwrap();
        contract::run_all(async || {
            let postgres = postgres.isolated().await;
            postgres.migrate_in(&schema, &app).await.unwrap();
            postgres.migrate_in(&schema, migrator()).await.unwrap();
            PostgresLockProvider::new(postgres, &schema)
        })
        .await;

        let postgres = postgres.isolated().await;
        providers_in_two_schemas_keep_their_keys_apart(&postgres).await;
    }

    async fn providers_in_two_schemas_keep_their_keys_apart(postgres: &PostgresClient) {
        let (jobs, mail) = (Schema::new("jobs").unwrap(), Schema::new("mail").unwrap());
        for schema in [&jobs, &mail] {
            postgres.migrate_in(schema, migrator()).await.unwrap();
        }
        let key = LockKey::new("nightly").unwrap();
        let ttl = Ttl::new(Duration::from_secs(60)).unwrap();

        let mut held = Vec::new();
        for schema in [&jobs, &mail] {
            let provider = PostgresLockProvider::new(postgres.clone(), schema);
            let acquired = provider.try_acquire(&key, ttl).await;
            assert!(let Ok(TryAcquire::Acquired(lease)) = acquired, "{schema}");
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
