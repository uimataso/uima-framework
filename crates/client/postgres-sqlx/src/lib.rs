//! Connects a service to Postgres through sqlx.
//!
//! # Examples
//!
//! ```no_run
//! # async fn run() -> anyhow::Result<()> {
//! use sqlx::migrate::Migrator;
//! use uima_config::Env;
//! use uima_client_postgres_sqlx::{PostgresClient, PostgresConfig, PostgresTarget};
//!
//! # static MIGRATOR: Migrator = Migrator::DEFAULT;
//! // static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
//!
//! let env = Env::from_process();
//! let target = PostgresTarget::from_env(&env, "POSTGRES", "app")?;
//! let config = PostgresConfig::default().with_env(&env, "POSTGRES")?;
//!
//! let postgres = PostgresClient::connect(&target, &config).await?;
//! postgres.migrate(&MIGRATOR).await?;
//! # Ok(())
//! # }
//! ```
//!
//! # Features
//!
//! - `testing`: adds the `testing` module, with `TestPostgres` for a database per test case.

use std::time::Duration;
use std::{fmt, io};

use anyhow::Context as _;
use sqlx::migrate::Migrator;
use sqlx::pool::PoolConnection;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, Connection as _, PgConnection, PgPool};
use tracing::info;
use uima_core::Failure;

mod config;
mod database_name;
mod error;
mod max_connections;
mod postgres_url;
mod schema;
mod target;
#[cfg(feature = "testing")]
pub mod testing;
#[cfg(test)]
mod tests;
mod transaction;

use config::whole_millis;
pub use config::{AcquireTimeout, LockTimeout, PostgresConfig};
pub use database_name::DatabaseName;
pub use error::PgContext;
pub use max_connections::{InvalidMaxConnections, MaxConnections};
pub use postgres_url::{PostgresUrl, PostgresUrlErrorKind};
pub use schema::{Schema, SchemaErrorKind};
pub use target::PostgresTarget;
pub use transaction::PostgresTransaction;

/// A pool of connections to one database.
#[derive(Clone)]
pub struct PostgresClient {
    pool: PgPool,
}

impl PostgresClient {
    /// Connects, creating the database when it doesn't exist.
    ///
    /// Checking the database, creating it and opening the pool each give up after
    /// `acquire_timeout`, so connecting can take up to three times it.
    ///
    /// Connect directly or through a pooler in session mode. A pooler in transaction mode gives
    /// each transaction any of its connections, so `lock_timeout` and the migration lock may not
    /// hold, and the `search_path` of [`migrate_in`](Self::migrate_in) stays on connections the app
    /// then uses.
    pub async fn connect(target: &PostgresTarget, config: &PostgresConfig) -> anyhow::Result<Self> {
        let PostgresTarget { url, database } = target;
        let options = url
            .connect_options(database)
            .with_context(|| format!("invalid postgres url {url}"))?;
        let acquire_timeout = config.acquire_timeout.get();

        if !database_exists(target, &options, acquire_timeout).await? {
            create_database(target, &options, acquire_timeout).await?;
        }

        let pool = PgPoolOptions::new()
            .max_connections(config.max_connections.get())
            .acquire_timeout(acquire_timeout)
            .after_connect({
                let lock_timeout = config.lock_timeout.get();
                move |connection, _| {
                    Box::pin(async move { set_lock_timeout(connection, lock_timeout).await })
                }
            })
            .connect_with(options)
            .await
            .with_context(|| format!("failed to open a pool on database {database} on {url}"))?;

        info!(%url, %database, "connected to postgres");

        Ok(Self { pool })
    }

    /// Runs `migrator` on its own connection, without `lock_timeout`, so instances starting
    /// together can wait on the migration lock for as long as a migration takes. A migration
    /// waiting on a lock blocks every later statement on that table, so running instances' queries
    /// on it fail on their `lock_timeout` until the lock is released.
    pub async fn migrate(&self, migrator: &Migrator) -> anyhow::Result<()> {
        let pool = self.migrating(None).await?;
        let migrated = migrator.run(&pool).await;
        pool.close().await;
        migrated.context("failed to migrate postgres")?;

        info!("migrated postgres");

        Ok(())
    }

    /// Runs `migrator` as [`migrate`](Self::migrate) does, in `schema`, which it creates when it
    /// doesn't exist. The tables its migrations make and the table that records them go in
    /// `schema`, so one migrator can run in several schemas, each with tables of its own. `schema`
    /// is alone on the migrations' `search_path`, so they don't find an extension's types in
    /// another schema.
    ///
    /// Making the schema takes the database's `CREATE`; using one that exists doesn't.
    ///
    /// Fails for a schema named for the connecting role, which the default `search_path` puts
    /// before `public`, where the app's own tables would then go.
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

    /// A pool of one connection for migrating, without `lock_timeout`, whose `search_path` is
    /// `schema` alone when given.
    async fn migrating(&self, schema: Option<&Schema>) -> anyhow::Result<PgPool> {
        let search_path = schema.map(|schema| format!(r#""{schema}""#));
        PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(self.pool.options().get_acquire_timeout())
            .after_connect(move |connection, _| {
                let search_path = search_path.clone();
                Box::pin(async move {
                    if let Some(search_path) = search_path {
                        set_search_path(connection, &search_path).await?;
                    }
                    Ok(())
                })
            })
            .connect_with(self.pool.connect_options().as_ref().clone())
            .await
            .context("failed to connect to postgres for migrating")
    }

    /// The pool, whose connections carry `lock_timeout` for their whole session. Session state
    /// stays on a connection for whoever takes it next, so inside a transaction change a setting
    /// with `SET LOCAL` and take an advisory lock with `pg_advisory_xact_lock`.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// A connection from the pool, back in it when dropped, so a repo runs a statement the same
    /// way here and on a [`PostgresTransaction`]. Session state on it follows the rule on
    /// [`pool`](Self::pool).
    pub async fn conn(&self) -> Result<PoolConnection<sqlx::Postgres>, Failure> {
        self.pool
            .acquire()
            .await
            .pg_context("failed to take a pooled connection")
    }
}

impl fmt::Debug for PostgresClient {
    /// Shows the database, not the connect options, which hold the password.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PostgresClient")
            .field("database", &self.pool.connect_options().get_database())
            .finish_non_exhaustive()
    }
}

/// Whether `target`'s database exists, found by connecting to it, so a user that can't reach
/// the `postgres` maintenance database, as on some hosted servers, works when its database
/// already exists.
async fn database_exists(
    target: &PostgresTarget,
    options: &PgConnectOptions,
    timeout: Duration,
) -> anyhow::Result<bool> {
    /// SQLSTATE `invalid_catalog_name`, for a database that doesn't exist.
    const MISSING_DATABASE: &str = "3D000";

    let PostgresTarget { url, database } = target;
    match connect_within(options, timeout).await {
        Ok(probe) => {
            let _ = probe.close().await;
            Ok(true)
        }
        Err(error) if has_sqlstate(&error, MISSING_DATABASE) => Ok(false),
        Err(error) => {
            Err(error).with_context(|| format!("failed to connect to database {database} on {url}"))
        }
    }
}

/// Creates `target`'s database from the `postgres` maintenance database, taking one another
/// instance created first as created, and gives up after `timeout`.
async fn create_database(
    target: &PostgresTarget,
    options: &PgConnectOptions,
    timeout: Duration,
) -> anyhow::Result<()> {
    /// SQLSTATEs for a database another instance created first, `duplicate_database`, or
    /// `unique_violation` when both instances got past Postgres' own check.
    const CREATED_ELSEWHERE: [&str; 2] = ["42P04", "23505"];

    let PostgresTarget { url, database } = target;
    let created = within(timeout, async {
        let mut maintenance =
            PgConnection::connect_with(&options.clone().database("postgres")).await?;
        // A `DatabaseName` holds no `"`, so it can't end the quoted name.
        let create = format!(r#"CREATE DATABASE "{database}""#);
        let created = sqlx::raw_sql(AssertSqlSafe(create))
            .execute(&mut maintenance)
            .await;
        let _ = maintenance.close().await;
        created.map(|_| ())
    });
    match created.await {
        Ok(()) => {
            info!(%database, "created the database");
            Ok(())
        }
        Err(error)
            if CREATED_ELSEWHERE
                .iter()
                .any(|code| has_sqlstate(&error, code)) =>
        {
            Ok(())
        }
        Err(error) => {
            Err(error).with_context(|| format!("failed to create database {database} on {url}"))
        }
    }
}

/// One connection to `options`, given up after `timeout`.
async fn connect_within(
    options: &PgConnectOptions,
    timeout: Duration,
) -> Result<PgConnection, sqlx::Error> {
    within(timeout, PgConnection::connect_with(options)).await
}

/// `work`'s result, or a timeout error once `timeout` passes.
async fn within<T>(
    timeout: Duration,
    work: impl Future<Output = Result<T, sqlx::Error>>,
) -> Result<T, sqlx::Error> {
    tokio::time::timeout(timeout, work).await.map_err(|_| {
        sqlx::Error::Io(io::Error::new(
            io::ErrorKind::TimedOut,
            "the server didn't finish within the acquire timeout",
        ))
    })?
}

/// Sets `lock_timeout` on a new pool connection, before any query runs on it. Not on the
/// connection's startup options, which PgBouncer refuses, and through `set_config`, which binds
/// the value instead of writing it into the SQL.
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

/// Sets `search_path` on a new connection, through `set_config` as [`set_lock_timeout`] does.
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

/// Creates `schema` when it doesn't exist, taking one another instance created first as created.
/// Looks for it first, since `CREATE SCHEMA IF NOT EXISTS` takes the database's `CREATE` even for
/// a schema that exists, which a role given a schema made for it often lacks.
async fn create_schema(pool: &PgPool, schema: &Schema) -> anyhow::Result<()> {
    /// SQLSTATEs for a schema another instance created first, `duplicate_schema`, or
    /// `unique_violation` when both instances got past Postgres' own check.
    const CREATED_ELSEWHERE: [&str; 2] = ["42P06", "23505"];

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
