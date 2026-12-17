//! Connects a service to a SQLite database file through sqlx.
//!
//! # Examples
//!
//! ```no_run
//! # async fn run() -> anyhow::Result<()> {
//! use sqlx::migrate::Migrator;
//! use uima_config::Env;
//! use uima_client_sqlite_sqlx::{Sqlite, SqliteConfig, SqlitePath};
//!
//! # static MIGRATOR: Migrator = Migrator::DEFAULT;
//! // static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
//!
//! let env = Env::from_process();
//! // SQLITE_PATH=/data/app.sqlite3
//! let path = SqlitePath::from_env(&env, "SQLITE")?;
//! let config = SqliteConfig::default().with_env(&env, "SQLITE")?;
//!
//! let sqlite = Sqlite::connect(&path, &config).await?;
//! sqlite.migrate(&MIGRATOR).await?;
//! # Ok(())
//! # }
//! ```
//!
//! A repo, written once for the pool and a transaction:
//!
//! ```
//! use uima_client_sqlite_sqlx::{Source, Sqlite, SqliteContext as _};
//! use uima_core::Failure;
//!
//! trait PullRepo {
//!     async fn save(&self, id: i64) -> Result<(), Failure>;
//! }
//!
//! impl<S: Source> PullRepo for Sqlite<S> {
//!     async fn save(&self, id: i64) -> Result<(), Failure> {
//!         let mut conn = self.conn().await?;
//!         // BEGIN IMMEDIATE on the pool, SAVEPOINT in a transaction
//!         let mut tx = conn.begin().await?;
//!         sqlx::query("INSERT INTO pulls (id) VALUES ($1)")
//!             .bind(id)
//!             .execute(&mut *tx)
//!             .await
//!             .sqlite_context("failed to save the pull")?;
//!         sqlx::query("INSERT INTO pull_items (pull_id) VALUES ($1)")
//!             .bind(id)
//!             .execute(&mut *tx)
//!             .await
//!             .sqlite_context("failed to save the pull's items")?;
//!         tx.commit().await.sqlite_context("failed to commit the pull")
//!     }
//! }
//! ```
//!
//! # The database file
//!
//! - One process opens it, so a service on it runs one instance.
//! - A commit is on disk once it returns.
//! - Foreign keys are checked on every connection, which SQLite leaves off by
//!   default.
//!
//! # Features
//!
//! - `testing`: adds the `testing` module, with `TestSqlite` for a database per
//!   test case.

use anyhow::Context as _;
use sqlx::migrate::{Migration, Migrator};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{AssertSqlSafe, SqlSafeStr as _, SqlitePool};
use tracing::info;

mod config;
mod error;
mod source;
mod sqlite_path;
mod table_prefix;
#[cfg(feature = "testing")]
pub mod testing;
#[cfg(all(test, feature = "testing"))]
mod tests;
mod transaction;

use config::whole_millis;
pub use config::{AcquireTimeout, BusyTimeout, MaxConnections, SqliteConfig};
pub use error::SqliteContext;
pub use source::{Conn, InTransaction, Pool, Source};
pub use sqlite_path::{SqlitePath, SqlitePathErrorKind};
pub use table_prefix::{TablePrefix, TablePrefixErrorKind};

/// The placeholder a migration run by [`Sqlite::migrate_in`] writes where the
/// prefix goes.
pub const PREFIX_PLACEHOLDER: &str = "{prefix}";

/// One database file, reached through its pool or through an open transaction.
///
/// `Sqlite` is `Sqlite<Pool>`, and [`begin`](uima_core::HasTransaction::begin)
/// gives a `Sqlite<InTransaction>`.
#[derive(Debug, Clone)]
pub struct Sqlite<S = Pool> {
    pub(crate) source: S,
}

impl<S: Source> Sqlite<S> {
    /// A connection from the source, given back when dropped.
    ///
    /// A repo changes no setting on it with `PRAGMA`, which stays on a pooled
    /// connection for whoever takes it next, even when set in a transaction that rolls
    /// back.
    ///
    /// # Errors
    ///
    /// On the pool, fails with a [`Failure`](uima_core::Failure) when no connection
    /// comes within `acquire_timeout`, opening a new connection fails, or the pool was
    /// closed through [`pool`](Sqlite::pool). In a transaction it fails as
    /// [`Other`](uima_core::FailureKind::Other), rather than waiting, while a
    /// connection taken before is still held, as one taken while calling another port
    /// of the same transaction would wait for itself.
    pub async fn conn(&self) -> Result<Conn<'_, S>, uima_core::Failure> {
        Ok(Conn {
            inner: self.source.conn().await?,
        })
    }
}

impl Sqlite {
    /// Opens the database file at `path`, creating it when it isn't there, giving up
    /// after `acquire_timeout`.
    ///
    /// # Errors
    ///
    /// Fails when:
    ///
    /// - the file can't be opened or created, or no connection comes within
    ///   `acquire_timeout`;
    /// - the file's directory isn't there, as the app doesn't create it, so a volume
    ///   that isn't mounted fails here rather than leaving the database somewhere it
    ///   doesn't last;
    /// - the directory can't be read;
    /// - the file isn't a SQLite database;
    /// - the file can't be put in WAL journal mode.
    pub async fn connect(path: &SqlitePath, config: &SqliteConfig) -> anyhow::Result<Self> {
        let failed = || format!("failed to open {path}");

        let existed = file_exists(path).await?;

        let options = SqliteConnectOptions::new()
            .filename(path.as_path())
            .create_if_missing(true)
            .foreign_keys(true)
            .synchronous(SqliteSynchronous::Full)
            .busy_timeout(whole_millis(config.busy_timeout.get()));
        let pool = SqlitePoolOptions::new()
            .max_connections(config.max_connections.get())
            .acquire_timeout(config.acquire_timeout.get())
            .connect_with(options)
            .await
            .with_context(failed)?;
        // On the file rather than each connection, since it lasts and changing it waits on no
        // `busy_timeout`.
        let mode: String = sqlx::query_scalar("PRAGMA journal_mode = WAL")
            .fetch_one(&pool)
            .await
            .with_context(failed)?;
        anyhow::ensure!(
            mode == "wal",
            "{path} stays in journal mode {mode}, not WAL"
        );

        if !existed {
            info!(%path, "created a sqlite database");
        }
        info!(%path, "opened sqlite");

        Ok(Self {
            source: Pool {
                pool,
                path: path.clone(),
            },
        })
    }

    /// Runs `migrator`, the app's own migrations.
    ///
    /// # Errors
    ///
    /// Fails when no connection comes within `acquire_timeout`, or a migration fails.
    pub async fn migrate(&self, migrator: &Migrator) -> anyhow::Result<()> {
        migrator
            .run(self.pool())
            .await
            .context("failed to migrate sqlite")?;

        info!(path = %self.path(), "migrated sqlite");

        Ok(())
    }

    /// Runs a crate's `migrator` with each [`PREFIX_PLACEHOLDER`] in its migrations
    /// replaced by `prefix`, recording what ran in the migrator's table, named with
    /// `prefix` in front, so two prefixes keep their tables and records apart.
    ///
    /// # Errors
    ///
    /// Fails when no connection comes within `acquire_timeout`, or a migration fails,
    /// has no placeholder, or has what looks like a misspelled one, such as `{prefx}`,
    /// since its names would then clash with another prefix's.
    pub async fn migrate_in(
        &self,
        prefix: &TablePrefix,
        migrator: &Migrator,
    ) -> anyhow::Result<()> {
        let prefixed = prefixed(prefix, migrator)
            .with_context(|| format!("failed to migrate sqlite with prefix {prefix}"))?;
        prefixed
            .run(self.pool())
            .await
            .with_context(|| format!("failed to migrate sqlite with prefix {prefix}"))?;

        info!(path = %self.path(), %prefix, "migrated sqlite");

        Ok(())
    }

    /// The pool, whose connections each wait up to `busy_timeout` for another's write.
    pub fn pool(&self) -> &SqlitePool {
        &self.source.pool
    }

    /// The database file's path.
    pub fn path(&self) -> &SqlitePath {
        &self.source.path
    }
}

/// Whether the file at `path` is there, failing when its directory isn't or can't
/// be read.
async fn file_exists(path: &SqlitePath) -> anyhow::Result<bool> {
    let is_dir = match tokio::fs::metadata(path.dir()).await {
        Ok(metadata) => metadata.is_dir(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read the directory of {path}"));
        }
    };
    anyhow::ensure!(
        is_dir,
        "the directory of {path} doesn't exist; create it beforehand"
    );
    tokio::fs::try_exists(path.as_path())
        .await
        .with_context(|| format!("failed to open {path}"))
}

/// `migrator` with `prefix` in place of each placeholder and in front of its table
/// name.
fn prefixed(prefix: &TablePrefix, migrator: &Migrator) -> anyhow::Result<Migrator> {
    let mut migrations = Vec::new();
    for migration in migrator.iter() {
        let template = migration.sql.as_str();
        anyhow::ensure!(
            template.contains(PREFIX_PLACEHOLDER),
            "migration {} has no {PREFIX_PLACEHOLDER}",
            migration.version,
        );
        let sql = template.replace(PREFIX_PLACEHOLDER, prefix.as_str());
        if let Some(placeholder) = placeholder_left(&sql) {
            anyhow::bail!(
                "migration {} has {placeholder}, where only {PREFIX_PLACEHOLDER} is replaced",
                migration.version,
            );
        }
        migrations.push(Migration::new(
            migration.version,
            migration.description.clone(),
            migration.migration_type,
            AssertSqlSafe(sql).into_sql_str(),
            migration.no_tx,
        ));
    }

    let mut prefixed = Migrator::with_migrations(migrations);
    // sqlx has no getter for the name the crate's migrator set, only this field it keeps public.
    prefixed.dangerous_set_table_name(format!("{prefix}_{}", migrator.table_name));
    Ok(prefixed)
}

/// The first `{word}` in `sql`, of lowercase letters and `_`, which reads as a
/// placeholder.
fn placeholder_left(sql: &str) -> Option<&str> {
    let mut rest = sql;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        let word = after
            .find(|c: char| !(c.is_ascii_lowercase() || c == '_'))
            .unwrap_or(after.len());
        if word > 0 && after[word..].starts_with('}') {
            return Some(&rest[start..start + word + 2]);
        }
        rest = after;
    }
    None
}
