//! [`Source`] and the two sources there are, [`Pool`] and [`InTransaction`], with
//! [`Conn`], a connection taken from either.

use std::fmt;
use std::ops::{Deref, DerefMut};

use sqlx::pool::PoolConnection;
use sqlx::{Acquire as _, PgConnection, PgPool};
use tokio::sync::{MappedMutexGuard, Mutex, MutexGuard};
use uima_core::{Failure, FailureKind};

use crate::error::PgContext as _;

/// What a transaction begins with.
///
/// READ COMMITTED whatever the database's default, so a row another transaction
/// deleted is not found rather than a serialization failure, and a repo's locking
/// reads see the rows committed since its last statement.
pub(crate) const BEGIN: &str = "BEGIN ISOLATION LEVEL READ COMMITTED";

/// Where a [`Postgres`](crate::Postgres) takes its connection, the [`Pool`] or the
/// one connection of an open transaction ([`InTransaction`]).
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
    /// On the pool it begins with `BEGIN ISOLATION LEVEL READ COMMITTED`, and in a
    /// transaction it is a `SAVEPOINT`, so the repo's statements land all or none
    /// either way. A repo begins with this, not with sqlx's `begin`, whose plain
    /// `BEGIN` takes the database's default isolation.
    ///
    /// Its locks last until the outermost transaction ends, and so does the
    /// subtransaction of each one in a transaction that writes, even once released.
    /// Past 64 of them Postgres no longer caches them for the transaction, and every
    /// session's reads then look them up in `pg_subtrans`, so a use case writing many
    /// rows in one transaction writes them in one repo call rather than one per row.
    ///
    /// # Errors
    ///
    /// Fails with a [`Failure`] of the kind the database's error shows when the `BEGIN`
    /// or `SAVEPOINT` fails.
    pub async fn begin(&mut self) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, Failure> {
        S::begin(&mut self.inner).await
    }
}

impl<S: Source> Deref for Conn<'_, S> {
    type Target = PgConnection;

    fn deref(&self) -> &PgConnection {
        &self.inner
    }
}

impl<S: Source> DerefMut for Conn<'_, S> {
    fn deref_mut(&mut self) -> &mut PgConnection {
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
    pub(crate) pool: PgPool,
}

impl Source for Pool {}

impl sealed::Sealed for Pool {
    type Conn<'a> = PoolConnection<sqlx::Postgres>;

    async fn conn(&self) -> Result<Self::Conn<'_>, Failure> {
        self.pool
            .acquire()
            .await
            .pg_context("failed to take a pooled connection")
    }

    async fn begin(
        conn: &mut PgConnection,
    ) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, Failure> {
        sqlx::Connection::begin_with(conn, BEGIN)
            .await
            .pg_context("failed to begin")
    }
}

impl fmt::Debug for Pool {
    /// Shows the database, not the connect options, which hold the password.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pool")
            .field("database", &self.pool.connect_options().get_database())
            .finish_non_exhaustive()
    }
}

/// The one connection of an open transaction, which rolls back when dropped without
/// `commit`.
#[derive(Debug)]
pub struct InTransaction {
    pub(crate) tx: Mutex<sqlx::Transaction<'static, sqlx::Postgres>>,
}

impl Source for InTransaction {}

impl sealed::Sealed for InTransaction {
    type Conn<'a> = MappedMutexGuard<'a, PgConnection>;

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
        conn: &mut PgConnection,
    ) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, Failure> {
        conn.begin().await.pg_context("failed to begin a savepoint")
    }
}

pub(crate) mod sealed {
    use super::*;

    /// How a source takes a connection and begins on it, kept in the crate so a repo
    /// begins only through [`Conn::begin`].
    pub trait Sealed {
        /// A connection taken from the source, given back when dropped.
        type Conn<'a>: DerefMut<Target = PgConnection> + Send
        where
            Self: 'a;

        /// Takes a connection.
        fn conn(&self) -> impl Future<Output = Result<Self::Conn<'_>, Failure>> + Send;

        /// Begins a transaction on `conn`, a connection from this source.
        fn begin(
            conn: &mut PgConnection,
        ) -> impl Future<Output = Result<sqlx::Transaction<'_, sqlx::Postgres>, Failure>> + Send;
    }
}
