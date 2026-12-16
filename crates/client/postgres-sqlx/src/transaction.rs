//! [`PostgresTransaction`], a Postgres transaction as a [`Transaction`].

use sqlx::PgConnection;
use tokio::sync::{MappedMutexGuard, Mutex, MutexGuard};
use uima_core::{Failure, HasTransaction, Transaction};

use crate::PostgresClient;
use crate::error::failure;

/// A transaction on one pool connection, which rolls back when dropped without
/// `commit`.
///
/// An app implements its repos on it as on its context, reaching the connection
/// through
/// [`conn`](Self::conn).
#[derive(Debug)]
pub struct PostgresTransaction {
    tx: Mutex<sqlx::Transaction<'static, sqlx::Postgres>>,
}

impl PostgresTransaction {
    /// The transaction's connection, held until the guard drops. Another `conn` on the
    /// same transaction waits for that, so drop the guard before calling another of its
    /// methods.
    ///
    /// Session state on it follows the rule on [`PostgresClient::pool`].
    ///
    /// Never fails; it returns a `Result` like [`PostgresClient::conn`], so a repo's
    /// code is the same on both.
    pub async fn conn(&self) -> Result<MappedMutexGuard<'_, PgConnection>, Failure> {
        Ok(MutexGuard::map(self.tx.lock().await, |tx| &mut **tx))
    }
}

impl HasTransaction for PostgresClient {
    type Tx = PostgresTransaction;

    async fn begin(&self) -> Result<PostgresTransaction, Failure> {
        let tx = self.pool.begin().await.map_err(failure)?;
        Ok(PostgresTransaction { tx: Mutex::new(tx) })
    }
}

impl Transaction for PostgresTransaction {
    /// Fails when a statement failed earlier, since Postgres then answers `COMMIT` by
    /// rolling back without an error. A deferred constraint fails here as a
    /// [`Failure`], so a port whose contract names it checks it first with
    /// `SET CONSTRAINTS ... IMMEDIATE`.
    async fn commit(self) -> Result<(), Failure> {
        let mut tx = self.tx.into_inner();
        sqlx::raw_sql("SELECT 1")
            .execute(&mut *tx)
            .await
            .map_err(failure)?;
        tx.commit().await.map_err(failure)
    }

    async fn rollback(self) -> Result<(), Failure> {
        self.tx.into_inner().rollback().await.map_err(failure)
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use std::future::poll_fn;
    use std::pin::pin;
    use std::task::Poll;

    use sqlx::ConnectOptions as _;
    use uima_core::transaction::contract::{self, Probe, concurrency, concurrent_writes};
    use uima_core::{FailureKind, ScopedTransaction, Uuid};
    use uima_testing::check;

    use super::*;
    use crate::testing::{TestPostgres, test_migrator};
    use crate::{AcquireTimeout, MaxConnections, PostgresConfig};

    const WRITE: &str = "INSERT INTO probes (key) VALUES ($1::uuid)";
    const EXISTS: &str = "SELECT EXISTS (SELECT 1 FROM probes WHERE key = $1::uuid)";

    impl Probe for PostgresClient {
        async fn write(&self, key: Uuid) -> anyhow::Result<()> {
            sqlx::query(WRITE)
                .bind(key.to_string())
                .execute(self.pool())
                .await?;
            Ok(())
        }

        async fn exists(&self, key: Uuid) -> anyhow::Result<bool> {
            Ok(sqlx::query_scalar(EXISTS)
                .bind(key.to_string())
                .fetch_one(self.pool())
                .await?)
        }
    }

    impl Probe for PostgresTransaction {
        async fn write(&self, key: Uuid) -> anyhow::Result<()> {
            sqlx::query(WRITE)
                .bind(key.to_string())
                .execute(&mut *self.conn().await?)
                .await?;
            Ok(())
        }

        async fn exists(&self, key: Uuid) -> anyhow::Result<bool> {
            Ok(sqlx::query_scalar(EXISTS)
                .bind(key.to_string())
                .fetch_one(&mut *self.conn().await?)
                .await?)
        }
    }

    #[tokio::test]
    async fn contract() {
        let server = TestPostgres::start(&test_migrator().await).await;
        let isolated = async || server.isolated().await;

        contract::run_all(isolated).await;
        concurrency::run_all(isolated).await;
        concurrent_writes::run_all(isolated).await;
    }

    #[tokio::test]
    async fn a_begin_dropped_partway_loses_no_later_write() {
        let server = TestPostgres::start(&test_migrator().await).await;
        // One connection, so each write runs on the one the dropped begin used.
        let config = PostgresConfig {
            max_connections: MaxConnections::new(1).unwrap(),
            ..PostgresConfig::default()
        };
        let postgres = server.isolated_with(&config).await;
        let mut other = postgres.pool().connect_options().connect().await.unwrap();

        for polls in 1.. {
            let begun = polled(postgres.begin(), polls).await;

            let key = Uuid::now_v7();
            postgres.write(key).await.unwrap();
            let kept: bool = sqlx::query_scalar(EXISTS)
                .bind(key.to_string())
                .fetch_one(&mut other)
                .await
                .unwrap();
            check!(kept, "dropped after {polls} polls");

            if begun {
                break;
            }
        }
    }

    /// Polls `future` up to `polls` times, then drops it and what it returned. Gives
    /// whether it finished.
    async fn polled(future: impl Future, polls: usize) -> bool {
        let mut future = pin!(future);
        let mut left = polls;
        poll_fn(|cx| {
            left -= 1;
            match future.as_mut().poll(cx) {
                Poll::Ready(_) => Poll::Ready(true),
                Poll::Pending if left == 0 => Poll::Ready(false),
                Poll::Pending => Poll::Pending,
            }
        })
        .await
    }

    #[tokio::test]
    async fn a_transaction_fails_with_the_kind_of_its_cause() {
        let server = TestPostgres::start(&test_migrator().await).await;

        a_deferred_constraint_fails_the_commit(&server).await;
        begin_gives_up_on_a_full_pool_as_a_timeout(&server).await;
        ending_a_transaction_on_a_lost_connection_is_unavailable(&server).await;
        a_commit_that_conflicts_is_a_conflict(&server).await;
    }

    async fn a_deferred_constraint_fails_the_commit(server: &TestPostgres) {
        let tx = server
            .isolated()
            .await
            .transaction("create group")
            .await
            .unwrap();
        sqlx::raw_sql(
            "CREATE TEMP TABLE deferred (key INT UNIQUE DEFERRABLE INITIALLY DEFERRED); \
             INSERT INTO deferred VALUES (1), (1)",
        )
        .execute(&mut *tx.conn().await.unwrap())
        .await
        .unwrap();

        let error = tx.commit().await.unwrap_err();
        check!(error.to_string() == "failed to commit create group");
        check!(error.kind() == FailureKind::Other);
    }

    async fn begin_gives_up_on_a_full_pool_as_a_timeout(server: &TestPostgres) {
        let config = PostgresConfig {
            max_connections: MaxConnections::new(1).unwrap(),
            // Short, since the case waits it out, but long enough that connecting fits in it on a
            // busy machine.
            acquire_timeout: AcquireTimeout::from_secs(2),
            ..PostgresConfig::default()
        };
        let postgres = server.isolated_with(&config).await;

        let _held = postgres.pool().acquire().await.unwrap();
        let error = postgres.transaction("create group").await.unwrap_err();
        check!(error.to_string() == "failed to begin create group");
        check!(error.kind() == FailureKind::Timeout);
    }

    /// A transaction whose connection the server has closed.
    async fn cut_off(postgres: &PostgresClient) -> ScopedTransaction<PostgresTransaction> {
        let tx = postgres.transaction("create group").await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *tx.conn().await.unwrap())
            .await
            .unwrap();
        // Waits until the backend has exited.
        sqlx::query("SELECT pg_terminate_backend($1, 5000)")
            .bind(pid)
            .execute(postgres.pool())
            .await
            .unwrap();
        tx
    }

    async fn ending_a_transaction_on_a_lost_connection_is_unavailable(server: &TestPostgres) {
        let postgres = server.isolated().await;

        let error = cut_off(&postgres).await.commit().await.unwrap_err();
        check!(error.to_string() == "failed to commit create group");
        check!(error.kind() == FailureKind::Unavailable);

        let error = cut_off(&postgres).await.rollback().await.unwrap_err();
        check!(error.to_string() == "failed to roll back create group");
        check!(error.kind() == FailureKind::Unavailable);
    }

    /// A serializable transaction that has read the probes.
    async fn serializable(postgres: &PostgresClient) -> ScopedTransaction<PostgresTransaction> {
        let tx = postgres.transaction("create group").await.unwrap();
        let mut conn = tx.conn().await.unwrap();
        sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query("SELECT count(*) FROM probes")
            .execute(&mut *conn)
            .await
            .unwrap();
        drop(conn);
        tx
    }

    async fn a_commit_that_conflicts_is_a_conflict(server: &TestPostgres) {
        let postgres = server.isolated().await;

        // Each reads the probes and then writes one, so one of them must fail.
        let (first, second) = (serializable(&postgres).await, serializable(&postgres).await);
        first.write(Uuid::now_v7()).await.unwrap();
        second.write(Uuid::now_v7()).await.unwrap();
        first.commit().await.unwrap();

        let error = second.commit().await.unwrap_err();
        check!(error.to_string() == "failed to commit create group");
        check!(error.kind() == FailureKind::Conflict);
    }
}
