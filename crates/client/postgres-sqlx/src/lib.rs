//! Connects a service to Postgres through sqlx.
//!
//! # Examples
//!
//! ```no_run
//! # async fn run() -> anyhow::Result<()> {
//! use sqlx::migrate::Migrator;
//! use uima_config::Env;
//! use uima_client_postgres_sqlx::{Postgres, PostgresConfig, PostgresUrl};
//!
//! # static MIGRATOR: Migrator = Migrator::DEFAULT;
//! // static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
//!
//! let env = Env::from_process();
//! // POSTGRES_URL=postgres://app:password@db:5432/app?sslmode=verify-full
//! let url = PostgresUrl::from_env(&env, "POSTGRES")?;
//! let config = PostgresConfig::default().with_env(&env, "POSTGRES")?;
//!
//! let postgres = Postgres::connect(&url, &config).await?;
//! postgres.migrate(&MIGRATOR).await?;
//! # Ok(())
//! # }
//! ```
//!
//! A repo, written once for the pool and a transaction:
//!
//! ```
//! use uima_client_postgres_sqlx::{PgContext as _, Postgres, Source};
//! use uima_core::Failure;
//!
//! trait PullRepo {
//!     async fn save(&self, id: i64) -> Result<(), Failure>;
//! }
//!
//! impl<S: Source> PullRepo for Postgres<S> {
//!     async fn save(&self, id: i64) -> Result<(), Failure> {
//!         let mut conn = self.conn().await?;
//!         // BEGIN on the pool, SAVEPOINT in a transaction
//!         let mut tx = conn.begin().await?;
//!         sqlx::query("INSERT INTO pulls (id) VALUES ($1)")
//!             .bind(id)
//!             .execute(&mut *tx)
//!             .await
//!             .pg_context("failed to save the pull")?;
//!         sqlx::query("INSERT INTO pull_items (pull_id) VALUES ($1)")
//!             .bind(id)
//!             .execute(&mut *tx)
//!             .await
//!             .pg_context("failed to save the pull's items")?;
//!         tx.commit().await.pg_context("failed to commit the pull")
//!     }
//! }
//! ```
//!
//! # Features
//!
//! - `testing`: adds the `testing` module, with `TestPostgres` for a database per
//!   test case.

use std::time::Duration;

use anyhow::Context as _;
use sqlx::migrate::Migrator;
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, PgConnection, PgPool};
use tracing::info;

mod config;
mod error;
mod max_connections;
mod postgres_url;
mod schema;
mod source;
#[cfg(feature = "testing")]
pub mod testing;
#[cfg(test)]
mod tests;
mod transaction;

use config::whole_millis;
pub use config::{AcquireTimeout, LockTimeout, PostgresConfig};
pub use error::PgContext;
pub use max_connections::{InvalidMaxConnections, MaxConnections};
pub use postgres_url::{PostgresUrl, PostgresUrlErrorKind};
pub use schema::{Schema, SchemaErrorKind};
pub use source::{Conn, InTransaction, Pool, Source};

/// One database, reached through its pool or through an open transaction.
///
/// `Postgres` is `Postgres<Pool>`, and [`begin`](uima_core::HasTransaction::begin)
/// gives a `Postgres<InTransaction>`.
#[derive(Debug, Clone)]
pub struct Postgres<S = Pool> {
    pub(crate) source: S,
}

impl<S: Source> Postgres<S> {
    /// A connection from the source, given back when dropped.
    ///
    /// A repo changes no setting on it. One changed for the session stays on a pooled
    /// connection for whoever takes it next, and one changed with `SET LOCAL` in a
    /// repo's own transaction outlives a `SAVEPOINT`'s release. A repo takes an
    /// advisory lock inside a transaction with `pg_advisory_xact_lock`, which ends with
    /// it.
    ///
    /// # Errors
    ///
    /// On the pool, fails with a [`Failure`](uima_core::Failure) when no connection
    /// comes within `acquire_timeout`, opening a new connection fails, or the pool was
    /// closed through [`pool`](Postgres::pool). In a transaction it fails as
    /// [`Other`](uima_core::FailureKind::Other), rather than waiting, while a
    /// connection taken before is still held, as one taken while calling another port
    /// of the same transaction would wait for itself.
    pub async fn conn(&self) -> Result<Conn<'_, S>, uima_core::Failure> {
        Ok(Conn {
            inner: self.source.conn().await?,
        })
    }
}

impl Postgres {
    /// Connects to the URL's database, giving up after `acquire_timeout`.
    ///
    /// Connect directly or through a pooler in session mode, since one in transaction
    /// mode doesn't keep session state such as `lock_timeout`.
    ///
    /// # Errors
    ///
    /// Fails when it can't connect within `acquire_timeout`, and when the database
    /// doesn't exist, as the app doesn't create it. Fails with `PGHOSTADDR` set, as
    /// sqlx would take it over the URL's host.
    pub async fn connect(url: &PostgresUrl, config: &PostgresConfig) -> anyhow::Result<Self> {
        /// SQLSTATE `invalid_catalog_name`, for a database that doesn't exist.
        const MISSING_DATABASE: &str = "3D000";

        let options = url
            .connect_options()
            .with_context(|| format!("failed to connect to {url}"))?;

        let pool = PgPoolOptions::new()
            .max_connections(config.max_connections.get())
            .acquire_timeout(config.acquire_timeout.get())
            .after_connect({
                let lock_timeout = config.lock_timeout.get();
                move |connection, _| {
                    Box::pin(async move { set_lock_timeout(connection, lock_timeout).await })
                }
            })
            .connect_with(options)
            .await;
        let pool = match pool {
            Ok(pool) => pool,
            Err(error) if has_sqlstate(&error, MISSING_DATABASE) => {
                return Err(error).with_context(|| {
                    format!("the database of {url} doesn't exist; create it beforehand")
                });
            }
            Err(error) => {
                return Err(error).with_context(|| format!("failed to connect to {url}"));
            }
        };

        info!(%url, "connected to postgres");

        Ok(Self {
            source: Pool { pool },
        })
    }

    /// Runs `migrator` on its own connection, without `lock_timeout`, so instances
    /// starting together can wait on the migration lock for as long as a migration
    /// takes.
    ///
    /// A migration waiting on a lock blocks every later statement on that table, so
    /// running instances' queries on it fail on their `lock_timeout` until the lock is
    /// released.
    ///
    /// # Errors
    ///
    /// Fails when it can't connect within `acquire_timeout`, or a migration fails.
    pub async fn migrate(&self, migrator: &Migrator) -> anyhow::Result<()> {
        let pool = self.migrating(None).await?;
        let migrated = migrator.run(&pool).await;
        pool.close().await;
        migrated.context("failed to migrate postgres")?;

        info!("migrated postgres");

        Ok(())
    }

    /// Runs `migrator` as [`migrate`](Self::migrate) does, with `schema` alone on
    /// `search_path`.
    ///
    /// Creates `schema` when it doesn't exist.
    ///
    /// # Errors
    ///
    /// Fails as [`migrate`](Self::migrate) does, and when `schema` can't be created or
    /// is named for the connecting role, since the app's own tables would go there too.
    pub async fn migrate_in(&self, schema: &Schema, migrator: &Migrator) -> anyhow::Result<()> {
        let pool = self.migrating(Some(schema)).await?;
        let migrated = async {
            refuse_the_role_s_name(&pool, schema).await?;
            create_schema(&pool, schema).await?;
            migrator.run(&pool).await.context("failed to migrate")
        }
        .await;
        pool.close().await;
        migrated.with_context(|| format!("failed to migrate postgres in schema {schema}"))?;

        info!(%schema, "migrated postgres");

        Ok(())
    }

    /// The pool, whose connections carry `lock_timeout` for their whole session.
    ///
    /// A connection taken from it follows the rule on [`conn`](Postgres::conn).
    pub fn pool(&self) -> &PgPool {
        &self.source.pool
    }

    /// A pool of one connection for migrating, without `lock_timeout`, whose
    /// `search_path` is `schema` alone when given.
    async fn migrating(&self, schema: Option<&Schema>) -> anyhow::Result<PgPool> {
        let search_path = schema.map(|schema| format!(r#""{schema}""#));
        PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(self.pool().options().get_acquire_timeout())
            .after_connect(move |connection, _| {
                let search_path = search_path.clone();
                Box::pin(async move {
                    if let Some(search_path) = search_path {
                        set_search_path(connection, &search_path).await?;
                    }
                    Ok(())
                })
            })
            .connect_with(self.pool().connect_options().as_ref().clone())
            .await
            .context("failed to connect to postgres for migrating")
    }
}

/// Sets `lock_timeout` on a new pool connection, before any query runs on it.
///
/// It sets it through `set_config`, which binds the value instead of writing it
/// into the SQL, and not on the connection's startup options, which PgBouncer
/// refuses.
async fn set_lock_timeout(
    connection: &mut PgConnection,
    lock_timeout: Duration,
) -> sqlx::Result<()> {
    sqlx::query("SELECT set_config('lock_timeout', $1, false)")
        .bind(format!("{}ms", whole_millis(lock_timeout)))
        .execute(connection)
        .await?;
    Ok(())
}

/// Sets `search_path` on a new connection, through `set_config` as
/// [`set_lock_timeout`] does.
async fn set_search_path(connection: &mut PgConnection, search_path: &str) -> sqlx::Result<()> {
    sqlx::query("SELECT set_config('search_path', $1, false)")
        .bind(search_path)
        .execute(connection)
        .await?;
    Ok(())
}

/// Fails when `schema` is named for the connecting role.
async fn refuse_the_role_s_name(pool: &PgPool, schema: &Schema) -> anyhow::Result<()> {
    let role: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(pool)
        .await
        .context("failed to read the connecting role")?;
    anyhow::ensure!(
        role != schema.as_str(),
        "schema {schema} is named for the role, so the app's own tables would go in it"
    );
    Ok(())
}

/// Creates `schema` when it doesn't exist, taking one another instance created
/// first as created.
async fn create_schema(pool: &PgPool, schema: &Schema) -> anyhow::Result<()> {
    /// SQLSTATEs for a schema another instance created first, `duplicate_schema`, or
    /// `unique_violation` when both instances got past Postgres' own check.
    const CREATED_ELSEWHERE: [&str; 2] = ["42P06", "23505"];

    // `IF NOT EXISTS` alone takes the database's `CREATE` even for a schema that exists.
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT FROM pg_namespace WHERE nspname = $1)")
            .bind(schema.as_str())
            .fetch_one(pool)
            .await
            .with_context(|| format!("failed to look for schema {schema}"))?;
    if exists {
        return Ok(());
    }
    // A `Schema` holds no `"`, so it can't end the quoted name.
    let create = format!(r#"CREATE SCHEMA IF NOT EXISTS "{schema}""#);
    match sqlx::raw_sql(AssertSqlSafe(create)).execute(pool).await {
        Ok(_) => Ok(()),
        Err(error)
            if CREATED_ELSEWHERE
                .iter()
                .any(|code| has_sqlstate(&error, code)) =>
        {
            Ok(())
        }
        Err(error) => Err(error).with_context(|| format!("failed to create schema {schema}")),
    }
}

/// Whether `error` is a database error with the SQLSTATE `code`.
fn has_sqlstate(error: &sqlx::Error, code: &str) -> bool {
    error
        .as_database_error()
        .and_then(|error| error.code())
        .is_some_and(|actual| actual == code)
}
