//! [`Source`], where a [`Postgres`](crate::Postgres) takes its connection: [`Pool`]
//! or [`InTransaction`].

use std::fmt;
use std::ops::DerefMut;

use sqlx::pool::PoolConnection;
use sqlx::{Acquire as _, PgConnection, PgPool};
use tokio::sync::{MappedMutexGuard, Mutex, MutexGuard};
use uima_core::{Failure, FailureKind};

use crate::error::PgContext as _;

/// What a transaction begins with. READ COMMITTED whatever the database's default,
/// so a row another transaction deleted is not found rather than a serialization
/// failure, and a repo's locking reads see the rows committed since its last
/// statement.
pub(crate) const BEGIN: &str = "BEGIN ISOLATION LEVEL READ COMMITTED";

/// Where a [`Postgres`](crate::Postgres) takes its connection: the [`Pool`], or the
/// one connection of an open transaction, [`InTransaction`].
///
/// An app writes each repo once, over any source:
///
/// ```
/// use uima_client_postgres_sqlx::{PgContext as _, Postgres, Source};
/// use uima_core::Failure;
///
/// trait PullRepo {
///     async fn save(&self, id: i64) -> Result<(), Failure>;
/// }
///
/// impl<S: Source> PullRepo for Postgres<S> {
///     async fn save(&self, id: i64) -> Result<(), Failure> {
///         let mut conn = self.conn().await?;
///         // BEGIN on the pool, SAVEPOINT in a transaction
///         let mut tx = S::begin(&mut conn).await?;
///         sqlx::query("INSERT INTO pulls (id) VALUES ($1)")
///             .bind(id)
///             .execute(&mut *tx)
///             .await
///             .pg_context("failed to save the pull")?;
///         sqlx::query("INSERT INTO pull_items (pull_id) VALUES ($1)")
///             .bind(id)
///             .execute(&mut *tx)
///             .await
///             .pg_context("failed to save the pull's items")?;
///         tx.commit().await.pg_context("failed to commit the pull")
///     }
/// }
/// ```
///
/// Sealed: [`Pool`] and [`InTransaction`] are the only sources.
pub trait Source: fmt::Debug + Send + Sync + sealed::Sealed {
    /// A connection taken from the source, given back when dropped.
    type Conn<'a>: DerefMut<Target = PgConnection> + Send
    where
        Self: 'a;

    /// Takes a connection.
    fn conn(&self) -> impl Future<Output = Result<Self::Conn<'_>, Failure>> + Send;

    /// Begins a transaction of the repo's own on `conn`, a connection from this source:
    /// the framework's `BEGIN` on the pool, a `SAVEPOINT` in a transaction, so the
    /// repo's statements land all or none either way. A repo begins with this, not with
    /// sqlx's `begin`, whose plain `BEGIN` takes the database's default isolation.
    ///
    /// Its locks last until the outermost transaction ends, and a setting changed in it
    /// with `SET LOCAL` outlives a `SAVEPOINT`'s release, so a repo changes none.
    fn begin(
        conn: &mut PgConnection,
    ) -> impl Future<Output = Result<sqlx::Transaction<'_, sqlx::Postgres>, Failure>> + Send;
}

/// The pool's connections, one per statement or per repo's own transaction.
#[derive(Clone)]
pub struct Pool {
    pub(crate) pool: PgPool,
}

impl Source for Pool {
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

impl Source for InTransaction {
    type Conn<'a> = MappedMutexGuard<'a, PgConnection>;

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
        conn: &mut PgConnection,
    ) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, Failure> {
        conn.begin().await.pg_context("failed to begin a savepoint")
    }
}

mod sealed {
    pub trait Sealed {}

    impl Sealed for super::Pool {}
    impl Sealed for super::InTransaction {}
}
