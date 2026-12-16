//! [`Source`], where a [`Sqlite`](crate::Sqlite) takes its connection, and the two
//! there are, [`Pool`] and [`InTransaction`].

use std::fmt;
use std::ops::DerefMut;

use sqlx::pool::PoolConnection;
use sqlx::{Acquire as _, SqliteConnection, SqlitePool};
use tokio::sync::{MappedMutexGuard, Mutex, MutexGuard};
use uima_core::{Failure, FailureKind};

use crate::SqlitePath;
use crate::error::SqliteContext as _;

/// What a transaction begins with.
///
/// A deferred transaction that has read fails at once on its first write when
/// another connection wrote since, where an immediate one waits its turn, up to
/// `busy_timeout`, before reading.
pub(crate) const BEGIN: &str = "BEGIN IMMEDIATE";

/// Where a [`Sqlite`](crate::Sqlite) takes its connection, the [`Pool`] or the one
/// connection of an open transaction ([`InTransaction`]).
///
/// An app writes each repo once, over any source:
///
/// ```
/// use uima_client_sqlite_sqlx::{Source, Sqlite, SqliteContext as _};
/// use uima_core::Failure;
///
/// trait PullRepo {
///     async fn save(&self, id: i64) -> Result<(), Failure>;
/// }
///
/// impl<S: Source> PullRepo for Sqlite<S> {
///     async fn save(&self, id: i64) -> Result<(), Failure> {
///         let mut conn = self.conn().await?;
///         // BEGIN IMMEDIATE on the pool, SAVEPOINT in a transaction
///         let mut tx = S::begin(&mut conn).await?;
///         sqlx::query("INSERT INTO pulls (id) VALUES ($1)")
///             .bind(id)
///             .execute(&mut *tx)
///             .await
///             .sqlite_context("failed to save the pull")?;
///         sqlx::query("INSERT INTO pull_items (pull_id) VALUES ($1)")
///             .bind(id)
///             .execute(&mut *tx)
///             .await
///             .sqlite_context("failed to save the pull's items")?;
///         tx.commit().await.sqlite_context("failed to commit the pull")
///     }
/// }
/// ```
///
/// It is sealed, so [`Pool`] and [`InTransaction`] are the only sources.
pub trait Source: fmt::Debug + Send + Sync + sealed::Sealed {
    /// A connection taken from the source, given back when dropped.
    type Conn<'a>: DerefMut<Target = SqliteConnection> + Send
    where
        Self: 'a;

    /// Takes a connection.
    fn conn(&self) -> impl Future<Output = Result<Self::Conn<'_>, Failure>> + Send;

    /// Begins the repo's own transaction on `conn`, a connection from this source.
    ///
    /// On the pool it begins with `BEGIN IMMEDIATE`, and in a transaction it is a
    /// `SAVEPOINT`, so the repo's statements land all or none either way. A repo begins
    /// with this, not with sqlx's `begin`, whose plain `BEGIN` is deferred.
    fn begin(
        conn: &mut SqliteConnection,
    ) -> impl Future<Output = Result<sqlx::Transaction<'_, sqlx::Sqlite>, Failure>> + Send;
}

/// The pool's connections, one per statement or per repo's own transaction.
#[derive(Clone)]
pub struct Pool {
    pub(crate) pool: SqlitePool,
    pub(crate) path: SqlitePath,
}

impl Source for Pool {
    type Conn<'a> = PoolConnection<sqlx::Sqlite>;

    async fn conn(&self) -> Result<Self::Conn<'_>, Failure> {
        self.pool
            .acquire()
            .await
            .sqlite_context("failed to take a pooled connection")
    }

    async fn begin(
        conn: &mut SqliteConnection,
    ) -> Result<sqlx::Transaction<'_, sqlx::Sqlite>, Failure> {
        sqlx::Connection::begin_with(conn, BEGIN)
            .await
            .sqlite_context("failed to begin")
    }
}

impl fmt::Debug for Pool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pool")
            .field("path", &self.path.as_str())
            .finish_non_exhaustive()
    }
}

/// The one connection of an open transaction, which rolls back when dropped without
/// `commit`.
///
/// It holds the database's write lock until it ends, so transactions take turns,
/// and a write through the pool waits for the one open, up to `busy_timeout`. Keep
/// them short.
#[derive(Debug)]
pub struct InTransaction {
    pub(crate) tx: Mutex<sqlx::Transaction<'static, sqlx::Sqlite>>,
}

impl Source for InTransaction {
    type Conn<'a> = MappedMutexGuard<'a, SqliteConnection>;

    /// Fails, rather than waiting, while a connection taken before is still held, as
    /// one taken while calling another port of the same transaction would wait for
    /// itself.
    async fn conn(&self) -> Result<Self::Conn<'_>, Failure> {
        let guard = self.tx.try_lock().map_err(|_| {
            Failure::new(
                FailureKind::Other,
                anyhow::anyhow!(
                    "the transaction's connection is in use; drop it before calling \
                     another of the transaction's ports"
                ),
            )
        })?;
        Ok(MutexGuard::map(guard, |tx| &mut **tx))
    }

    async fn begin(
        conn: &mut SqliteConnection,
    ) -> Result<sqlx::Transaction<'_, sqlx::Sqlite>, Failure> {
        conn.begin()
            .await
            .sqlite_context("failed to begin a savepoint")
    }
}

mod sealed {
    pub trait Sealed {}

    impl Sealed for super::Pool {}
    impl Sealed for super::InTransaction {}
}
