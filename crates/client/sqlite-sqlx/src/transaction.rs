//! [`SqliteTransaction`], a SQLite transaction as a [`Transaction`].

use sqlx::SqliteConnection;
use tokio::sync::{MappedMutexGuard, Mutex, MutexGuard};
use uima_core::{Failure, HasTransaction, Transaction};

use crate::SqliteClient;
use crate::error::failure;

/// A transaction on one pool connection, which rolls back when dropped without
/// `commit`.
///
/// It begins with `BEGIN IMMEDIATE`, taking the database's write lock until it
/// ends, so transactions take turns, and a write through the client itself waits
/// for the one open, up to `busy_timeout`. Keep them short.
///
/// An app implements its repos on it as on its context, reaching the connection
/// through
/// [`conn`](Self::conn).
#[derive(Debug)]
pub struct SqliteTransaction {
    tx: Mutex<sqlx::Transaction<'static, sqlx::Sqlite>>,
}

impl SqliteTransaction {
    /// The transaction's connection, held until the guard drops. Another `conn` on the
    /// same transaction waits for that, so drop the guard before calling another of its
    /// methods.
    ///
    /// Never fails; it returns a `Result` like [`SqliteClient::conn`], so a repo's code
    /// is the same on both.
    pub async fn conn(&self) -> Result<MappedMutexGuard<'_, SqliteConnection>, Failure> {
        Ok(MutexGuard::map(self.tx.lock().await, |tx| &mut **tx))
    }
}

impl HasTransaction for SqliteClient {
    type Tx = SqliteTransaction;

    /// Waits up to `busy_timeout` for another transaction to end, failing as a
    /// [`Timeout`](uima_core::FailureKind::Timeout) after.
    async fn begin(&self) -> Result<SqliteTransaction, Failure> {
        // A deferred transaction that has read fails at once on its first write when another
        // connection wrote since, where an immediate one waits its turn before reading.
        let tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(failure)?;
        Ok(SqliteTransaction { tx: Mutex::new(tx) })
    }
}

impl Transaction for SqliteTransaction {
    async fn commit(self) -> Result<(), Failure> {
        self.tx.into_inner().commit().await.map_err(failure)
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
    use std::time::Duration;

    use uima_core::transaction::contract::{self, Probe, concurrency};
    use uima_core::{FailureKind, Uuid};
    use uima_testing::check;

    use super::*;
    use crate::testing::{TestSqlite, test_migrator};
    use crate::{BusyTimeout, MaxConnections, SqliteConfig};

    const WRITE: &str = "INSERT INTO probes (key) VALUES ($1)";
    const EXISTS: &str = "SELECT EXISTS (SELECT 1 FROM probes WHERE key = $1)";

    impl Probe for SqliteClient {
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

    impl Probe for SqliteTransaction {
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
        let sqlite = TestSqlite::new(&test_migrator().await).await;
        let isolated = async || sqlite.isolated().await;

        contract::run_all(isolated).await;
        concurrency::run_all(isolated).await;
        // Not `concurrent_writes`, since a write outside waits for the open transaction, as
        // `a_write_outside_waits_for_the_open_transaction` shows.
    }

    #[tokio::test]
    async fn a_begin_dropped_partway_loses_no_later_write() {
        let sqlite = TestSqlite::new(&test_migrator().await).await;
        // One connection, so each write runs on the one the dropped begin used.
        let config = SqliteConfig {
            max_connections: MaxConnections::new(1).unwrap(),
            ..SqliteConfig::default()
        };
        let client = sqlite.isolated_with(&config).await;
        let other = SqliteClient::connect(client.path(), &SqliteConfig::default())
            .await
            .unwrap();

        for polls in 1.. {
            let begun = polled(client.begin(), polls).await;

            let key = Uuid::now_v7();
            client.write(key).await.unwrap();
            check!(
                other.exists(key).await.unwrap(),
                "dropped after {polls} polls"
            );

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
    async fn transactions_take_turns() {
        let sqlite = TestSqlite::new(&test_migrator().await).await;

        a_transaction_waits_for_the_open_one_to_end(&sqlite).await;
        a_transaction_that_waits_past_the_busy_timeout_is_a_timeout(&sqlite).await;
        a_write_outside_waits_for_the_open_transaction(&sqlite).await;
        reads_outside_go_on_while_a_transaction_is_open(&sqlite).await;
    }

    async fn a_transaction_waits_for_the_open_one_to_end(sqlite: &TestSqlite) {
        let client = sqlite.isolated().await;
        let (first_key, second_key) = (Uuid::now_v7(), Uuid::now_v7());

        let first = client.transaction("first").await.unwrap();
        first.write(first_key).await.unwrap();
        let second = tokio::spawn({
            let client = client.clone();
            async move {
                let second = client.transaction("second").await.unwrap();
                // It began after the first ended, so it sees the first's write.
                let saw_first = second.exists(first_key).await.unwrap();
                second.write(second_key).await.unwrap();
                second.commit().await.unwrap();
                saw_first
            }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        check!(!second.is_finished());
        first.commit().await.unwrap();

        check!(second.await.unwrap());
        check!(client.exists(second_key).await.unwrap());
    }

    async fn a_transaction_that_waits_past_the_busy_timeout_is_a_timeout(sqlite: &TestSqlite) {
        let client = sqlite.isolated_with(&short_busy_timeout()).await;

        let _open = client.transaction("first").await.unwrap();
        let error = client.transaction("second").await.unwrap_err();
        check!(error.to_string() == "failed to begin second");
        check!(error.kind() == FailureKind::Timeout);
    }

    async fn a_write_outside_waits_for_the_open_transaction(sqlite: &TestSqlite) {
        let client = sqlite.isolated_with(&short_busy_timeout()).await;

        let open = client.transaction("open").await.unwrap();
        check!(client.write(Uuid::now_v7()).await.is_err());
        open.rollback().await.unwrap();
        client.write(Uuid::now_v7()).await.unwrap();
    }

    async fn reads_outside_go_on_while_a_transaction_is_open(sqlite: &TestSqlite) {
        let client = sqlite.isolated_with(&short_busy_timeout()).await;
        let key = Uuid::now_v7();
        client.write(key).await.unwrap();

        let open = client.transaction("open").await.unwrap();
        open.write(Uuid::now_v7()).await.unwrap();
        check!(client.exists(key).await.unwrap());
        open.commit().await.unwrap();
    }

    fn short_busy_timeout() -> SqliteConfig {
        SqliteConfig {
            busy_timeout: BusyTimeout::new(Duration::from_millis(200)).unwrap(),
            ..SqliteConfig::default()
        }
    }
}
