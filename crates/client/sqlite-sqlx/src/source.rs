//! [`Source`] and the two sources there are, [`Pool`] and [`InTransaction`], with
//! [`Conn`], a connection taken from either.

use std::fmt;
use std::ops::{Deref, DerefMut};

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
/// It is sealed, so [`Pool`] and [`InTransaction`] are the only sources.
pub trait Source: fmt::Debug + Send + Sync + sealed::Sealed {}

/// A connection taken from a [`Source`], given back when dropped.
pub struct Conn<'a, S: Source + 'a> {
    pub(crate) inner: S::Conn<'a>,
}

impl<S: Source> Conn<'_, S> {
    /// Begins the repo's own transaction on the connection.
    ///
    /// On the pool it begins with `BEGIN IMMEDIATE`, and in a transaction it is a
    /// `SAVEPOINT`, so the repo's statements land all or none either way. A repo begins
    /// with this, not with sqlx's `begin`, whose plain `BEGIN` is deferred.
    ///
    /// # Errors
    ///
    /// Fails with a [`Failure`] of the kind SQLite's error shows when the `BEGIN` or
    /// `SAVEPOINT` fails, such as [`Timeout`](uima_core::FailureKind::Timeout) when
    /// another connection holds the write lock past `busy_timeout`.
    pub async fn begin(&mut self) -> Result<sqlx::Transaction<'_, sqlx::Sqlite>, Failure> {
        S::begin(&mut self.inner).await
    }
}

impl<S: Source> Deref for Conn<'_, S> {
    type Target = SqliteConnection;

    fn deref(&self) -> &SqliteConnection {
        &self.inner
    }
}

impl<S: Source> DerefMut for Conn<'_, S> {
    fn deref_mut(&mut self) -> &mut SqliteConnection {
        &mut self.inner
    }
}

impl<S: Source> fmt::Debug for Conn<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Conn").finish_non_exhaustive()
    }
}

/// The pool's connections, one per statement or per repo's own transaction.
#[derive(Clone)]
pub struct Pool {
    pub(crate) pool: SqlitePool,
    pub(crate) path: SqlitePath,
}

impl Source for Pool {}

impl sealed::Sealed for Pool {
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

impl Source for InTransaction {}

impl sealed::Sealed for InTransaction {
    type Conn<'a> = MappedMutexGuard<'a, SqliteConnection>;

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

pub(crate) mod sealed {
    use super::*;

    /// How a source takes a connection and begins on it, kept in the crate so a repo
    /// begins only through [`Conn::begin`].
    pub trait Sealed {
        /// A connection taken from the source, given back when dropped.
        type Conn<'a>: DerefMut<Target = SqliteConnection> + Send
        where
            Self: 'a;

        /// Takes a connection.
        fn conn(&self) -> impl Future<Output = Result<Self::Conn<'_>, Failure>> + Send;

        /// Begins a transaction on `conn`, a connection from this source.
        fn begin(
            conn: &mut SqliteConnection,
        ) -> impl Future<Output = Result<sqlx::Transaction<'_, sqlx::Sqlite>, Failure>> + Send;
    }
}
