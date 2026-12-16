//! [`HasTransaction`] for [`Postgres`], and [`Transaction`] for
//! `Postgres<InTransaction>`.

use tokio::sync::Mutex;
use uima_core::{Failure, HasTransaction, Transaction};

use crate::error::failure;
use crate::source::BEGIN;
use crate::{InTransaction, Postgres};

impl HasTransaction for Postgres {
    type Tx = Postgres<InTransaction>;

    /// Begins with `BEGIN ISOLATION LEVEL READ COMMITTED`, whatever the database's
    /// default.
    async fn begin(&self) -> Result<Postgres<InTransaction>, Failure> {
        let tx = self.pool().begin_with(BEGIN).await.map_err(failure)?;
        Ok(Postgres {
            source: InTransaction { tx: Mutex::new(tx) },
        })
    }
}

impl Transaction for Postgres<InTransaction> {
    /// Fails when a statement failed earlier, since Postgres then answers `COMMIT` by
    /// rolling back without an error. A deferred constraint fails here as a
    /// [`Failure`], so a port whose contract names it checks it first with
    /// `SET CONSTRAINTS ... IMMEDIATE`.
    async fn commit(self) -> Result<(), Failure> {
        let mut tx = self.source.tx.into_inner();
        sqlx::raw_sql("SELECT 1")
            .execute(&mut *tx)
            .await
            .map_err(failure)?;
        tx.commit().await.map_err(failure)
    }

    async fn rollback(self) -> Result<(), Failure> {
        self.source
            .tx
            .into_inner()
            .rollback()
            .await
            .map_err(failure)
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
    use uima_testing::{assert, check};

    use super::*;
    use crate::testing::{TestPostgres, test_migrator};
    use crate::{AcquireTimeout, MaxConnections, Pool, PostgresConfig, Source};

    const WRITE: &str = "INSERT INTO probes (key) VALUES ($1::uuid)";
    const EXISTS: &str = "SELECT EXISTS (SELECT 1 FROM probes WHERE key = $1::uuid)";

    impl Probe for Postgres {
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

    impl Probe for Postgres<InTransaction> {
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
    async fn cut_off(postgres: &Postgres) -> ScopedTransaction<Postgres<InTransaction>> {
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
    async fn serializable(postgres: &Postgres) -> ScopedTransaction<Postgres<InTransaction>> {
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

    /// The connection's `transaction_isolation`.
    async fn isolation(conn: &mut sqlx::PgConnection) -> String {
        sqlx::query_scalar("SHOW transaction_isolation")
            .fetch_one(conn)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn transactions_are_read_committed_whatever_the_default() {
        let server = TestPostgres::start(&test_migrator().await).await;
        // One connection, so the session's default holds for every begin.
        let config = PostgresConfig {
            max_connections: MaxConnections::new(1).unwrap(),
            ..PostgresConfig::default()
        };
        let postgres = server.isolated_with(&config).await;
        sqlx::query("SET default_transaction_isolation = 'serializable'")
            .execute(postgres.pool())
            .await
            .unwrap();
        check!(isolation(&mut postgres.conn().await.unwrap()).await == "serializable");

        let tx = postgres.begin().await.unwrap();
        check!(isolation(&mut tx.conn().await.unwrap()).await == "read committed");
        tx.rollback().await.unwrap();

        let mut conn = postgres.conn().await.unwrap();
        let mut own = Pool::begin(&mut conn).await.unwrap();
        check!(isolation(&mut own).await == "read committed");
    }

    #[tokio::test]
    async fn a_repo_s_own_transaction_in_a_transaction_is_a_savepoint() {
        let server = TestPostgres::start(&test_migrator().await).await;
        let postgres = server.isolated().await;
        let (before, dropped, after) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());

        let tx = postgres.begin().await.unwrap();
        tx.write(before).await.unwrap();
        {
            let mut conn = tx.conn().await.unwrap();
            let mut own = InTransaction::begin(&mut conn).await.unwrap();
            sqlx::query(WRITE)
                .bind(dropped.to_string())
                .execute(&mut *own)
                .await
                .unwrap();
        }
        tx.write(after).await.unwrap();
        tx.commit().await.unwrap();

        check!(postgres.exists(before).await.unwrap());
        check!(!postgres.exists(dropped).await.unwrap());
        check!(postgres.exists(after).await.unwrap());

        // Released, its writes still go with the outer transaction.
        let released = Uuid::now_v7();
        let tx = postgres.begin().await.unwrap();
        {
            let mut conn = tx.conn().await.unwrap();
            let mut own = InTransaction::begin(&mut conn).await.unwrap();
            sqlx::query(WRITE)
                .bind(released.to_string())
                .execute(&mut *own)
                .await
                .unwrap();
            own.commit().await.unwrap();
        }
        tx.rollback().await.unwrap();
        check!(!postgres.exists(released).await.unwrap());
    }

    #[tokio::test]
    async fn taking_the_transaction_s_connection_twice_fails_rather_than_waits() {
        let server = TestPostgres::start(&test_migrator().await).await;
        let tx = server.isolated().await.begin().await.unwrap();

        let held = tx.conn().await.unwrap();
        let error = tx.write(Uuid::now_v7()).await.unwrap_err();
        check!(
            error
                .to_string()
                .contains("the transaction's connection is in use")
        );
        assert!(let Err(error) = tx.conn().await);
        check!(error.kind() == FailureKind::Other);

        drop(held);
        tx.write(Uuid::now_v7()).await.unwrap();
    }
}
