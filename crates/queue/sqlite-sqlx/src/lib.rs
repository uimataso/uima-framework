//! [`SqliteTaskStore`], a [`TaskStore`] that keeps tasks in a SQLite table.
//!
//! # Examples
//!
//! An app adds tasks in its transaction by implementing [`TaskQueue`] on it:
//!
//! ```no_run
//! use uima_client_sqlite_sqlx::{SqliteClient, SqliteTransaction, TablePrefix};
//! use uima_core::PortResult;
//! use uima_queue::{Task, TaskQueue};
//! use uima_queue_sqlite_sqlx::{SqliteTaskStore, migrator};
//!
//! struct Transaction {
//!     sqlite: SqliteTransaction,
//!     tasks: SqliteTaskStore,
//! }
//!
//! impl TaskQueue for Transaction {
//!     async fn enqueue<T: Task>(&self, task: &T) -> PortResult<()> {
//!         let mut conn = self.sqlite.conn().await?;
//!         self.tasks.enqueue_on(&mut *conn, task).await
//!     }
//! }
//!
//! async fn tasks(sqlite: SqliteClient) -> anyhow::Result<SqliteTaskStore> {
//!     let prefix = TablePrefix::new("queue")?;
//!     sqlite.migrate_in(&prefix, migrator()).await?;
//!     Ok(SqliteTaskStore::new(sqlite, &prefix))
//! }
//! ```
//!
//! # Triggers
//!
//! A trigger adds a task by inserting its `kind` and `payload` into the prefix's
//! `uima_tasks` table. Those two columns are the table's to write from SQL; the
//! others are the store's. The payload is JSON text, and isn't checked against the
//! [`Task`] of that kind.
//!
//! ```sql
//! CREATE TRIGGER photo_deleted AFTER DELETE ON photos
//! BEGIN
//!   INSERT INTO queue_uima_tasks (kind, payload)
//!   VALUES ('delete-file', json_object('key', OLD.key));
//! END;
//! ```

use std::error::Error;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::Context as _;
use sqlx::SqliteExecutor;
use sqlx::migrate::Migrator;
use uima_client_sqlite_sqlx::{SqliteClient, SqliteContext as _, TablePrefix};
use uima_core::PortResult;
use uima_queue::{
    Claim, ClaimedTask, Payload, Task, TaskId, TaskKind, TaskQueue, TaskStats, TaskStore, Written,
};

/// The migrations that make the `uima_tasks` table, to run with
/// [`SqliteClient::migrate_in`].
///
/// Running instances of the release before keep working after a later release's
/// migrations, but can't start again.
pub fn migrator() -> &'static Migrator {
    static MIGRATOR: LazyLock<Migrator> = LazyLock::new(|| {
        let mut migrator = sqlx::migrate!("./migrations");
        migrator.dangerous_set_table_name("_uima_queue_migrations");
        migrator
    });
    &MIGRATOR
}

/// A [`TaskStore`] on the `uima_tasks` table of a prefix, which [`migrator`] makes.
///
/// As a [`TaskQueue`] it adds a task on a connection of its own, outside any
/// transaction. For one inside, use [`enqueue_on`](Self::enqueue_on).
#[derive(Debug, Clone)]
pub struct SqliteTaskStore {
    sqlite: SqliteClient,
    /// `uima_tasks` with its prefix.
    table: Arc<str>,
}

impl SqliteTaskStore {
    /// A store on `sqlite`, with `prefix`, where [`migrator`] must have run.
    pub fn new(sqlite: SqliteClient, prefix: &TablePrefix) -> Self {
        Self {
            sqlite,
            table: prefix.table("uima_tasks").into(),
        }
    }

    /// Adds `task` on `e`, such as a transaction's connection.
    pub async fn enqueue_on<'c, T: Task>(
        &self,
        e: impl SqliteExecutor<'c>,
        task: &T,
    ) -> PortResult<()> {
        query::insert(e, &self.table, T::KIND, &Payload::of(task)?).await
    }
}

impl TaskQueue for SqliteTaskStore {
    async fn enqueue<T: Task>(&self, task: &T) -> PortResult<()> {
        self.enqueue_on(self.sqlite.pool(), task).await
    }
}

impl TaskStore for SqliteTaskStore {
    async fn claim(
        &self,
        kind: TaskKind,
        limit: u32,
        lease: Duration,
    ) -> PortResult<Vec<ClaimedTask>> {
        query::claim(self.sqlite.pool(), &self.table, kind, limit, lease).await
    }

    async fn complete(&self, claim: &Claim) -> PortResult<Written> {
        query::delete(self.sqlite.pool(), &self.table, claim).await
    }

    async fn retry(
        &self,
        claim: &Claim,
        delay: Duration,
        error: &(dyn Error + Send + Sync),
    ) -> PortResult<Written> {
        let error = error_text(error);
        query::set_due(self.sqlite.pool(), &self.table, claim, delay, &error).await
    }

    async fn give_up(
        &self,
        claim: &Claim,
        error: &(dyn Error + Send + Sync),
    ) -> PortResult<Written> {
        let error = error_text(error);
        query::set_given_up(self.sqlite.pool(), &self.table, claim, &error).await
    }

    async fn stats(&self, kind: TaskKind) -> PortResult<TaskStats> {
        query::stats(self.sqlite.pool(), &self.table, kind).await
    }
}

/// The most characters of an error a task keeps.
const ERROR_LEN: usize = 2048;

/// `error` and its causes, joined by `: `, without NULs, and cut to [`ERROR_LEN`]
/// characters, the last of them a `…` when cut. SQLite's `TEXT` holds a NUL, but a
/// task's error is the same text whichever store keeps it.
fn error_text(error: &dyn Error) -> String {
    let mut chain = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        chain.push_str(": ");
        chain.push_str(&error.to_string());
        cause = error.source();
    }

    let mut text: String = chain.chars().filter(|&c| c != '\0').collect();
    if text.chars().nth(ERROR_LEN).is_some() {
        let (end, _) = text
            .char_indices()
            .nth(ERROR_LEN - 1)
            .expect("it is longer");
        text.truncate(end);
        text.push('…');
    }
    text
}

mod query {
    use indoc::formatdoc;
    use sqlx::AssertSqlSafe;
    use sqlx::sqlite::SqliteQueryResult;

    use super::*;

    // Each read says in its `WHERE` whether `given_up_at` is null, which the table's indexes
    // go by.
    //
    // `table` is a checked prefix and a fixed name, never input.

    /// Now, in microseconds since the Unix epoch by SQLite's clock, which keeps
    /// milliseconds. A statement reads it once, after any wait on another connection's
    /// write.
    const NOW: &str = "CAST(unixepoch('subsec') * 1000000 AS INTEGER)";

    /// Adds a task of `kind` to `table`.
    pub async fn insert<'c>(
        e: impl SqliteExecutor<'c>,
        table: &str,
        kind: TaskKind,
        payload: &Payload,
    ) -> PortResult<()> {
        sqlx::query(AssertSqlSafe(format!(
            "INSERT INTO {table} (kind, payload) VALUES (?1, ?2)"
        )))
        .bind(kind.as_str())
        .bind(payload.as_json())
        .execute(e)
        .await
        .sqlite_context(format!("failed to add a task of kind {kind}"))?;
        Ok(())
    }

    /// Takes up to `limit` due tasks of `kind` in `table`. Writes take turns, so no
    /// other claim sees them due.
    pub async fn claim<'c>(
        e: impl SqliteExecutor<'c>,
        table: &str,
        kind: TaskKind,
        limit: u32,
        lease: Duration,
    ) -> PortResult<Vec<ClaimedTask>> {
        let rows: Vec<(i64, i64, String)> = sqlx::query_as(AssertSqlSafe(formatdoc! {"
            UPDATE {table}
            SET attempt = attempt + 1, due_at = {NOW} + ?3
            WHERE id IN (
              SELECT id FROM {table}
              WHERE kind = ?1 AND due_at <= {NOW} AND given_up_at IS NULL
              ORDER BY due_at, id
              LIMIT ?2
            )
            RETURNING id, attempt, payload
        "}))
        .bind(kind.as_str())
        .bind(i64::from(limit))
        .bind(micros(lease))
        .fetch_all(e)
        .await
        .sqlite_context(format!("failed to claim tasks of kind {kind}"))?;

        let mut claimed = Vec::with_capacity(rows.len());
        for (id, attempt, payload) in rows {
            let claim = Claim {
                id: TaskId::new(id).context("invalid task id in sqlite")?,
                attempt: u32::try_from(attempt).context("invalid task attempt in sqlite")?,
            };
            claimed.push(ClaimedTask {
                claim,
                payload: Payload::from_json(payload),
            });
        }
        Ok(claimed)
    }

    /// Deletes the task of `claim` from `table`.
    pub async fn delete<'c>(
        e: impl SqliteExecutor<'c>,
        table: &str,
        claim: &Claim,
    ) -> PortResult<Written> {
        let deleted = sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE id = ?1 AND attempt = ?2 AND given_up_at IS NULL"
        )))
        .bind(claim.id.get())
        .bind(i64::from(claim.attempt))
        .execute(e)
        .await
        .sqlite_context(format!("failed to complete task {}", claim.id))?;
        Ok(written(&deleted))
    }

    /// Makes the task of `claim` in `table` due after `delay`, with `error`.
    pub async fn set_due<'c>(
        e: impl SqliteExecutor<'c>,
        table: &str,
        claim: &Claim,
        delay: Duration,
        error: &str,
    ) -> PortResult<Written> {
        let updated = sqlx::query(AssertSqlSafe(formatdoc! {"
            UPDATE {table}
            SET due_at = {NOW} + ?3, last_error = ?4
            WHERE id = ?1 AND attempt = ?2 AND given_up_at IS NULL
        "}))
        .bind(claim.id.get())
        .bind(i64::from(claim.attempt))
        .bind(micros(delay))
        .bind(error)
        .execute(e)
        .await
        .sqlite_context(format!("failed to retry task {}", claim.id))?;
        Ok(written(&updated))
    }

    /// Gives up the task of `claim` in `table`, with `error`.
    pub async fn set_given_up<'c>(
        e: impl SqliteExecutor<'c>,
        table: &str,
        claim: &Claim,
        error: &str,
    ) -> PortResult<Written> {
        let updated = sqlx::query(AssertSqlSafe(formatdoc! {"
            UPDATE {table}
            SET given_up_at = {NOW}, last_error = ?3
            WHERE id = ?1 AND attempt = ?2 AND given_up_at IS NULL
        "}))
        .bind(claim.id.get())
        .bind(i64::from(claim.attempt))
        .bind(error)
        .execute(e)
        .await
        .sqlite_context(format!("failed to give up task {}", claim.id))?;
        Ok(written(&updated))
    }

    /// What `table` keeps of `kind`.
    pub async fn stats<'c>(
        e: impl SqliteExecutor<'c>,
        table: &str,
        kind: TaskKind,
    ) -> PortResult<TaskStats> {
        let (pending, oldest_age, given_up): (i64, Option<i64>, i64) =
            sqlx::query_as(AssertSqlSafe(formatdoc! {"
                SELECT
                  count(*),
                  {NOW} - min(added_at),
                  (SELECT count(*) FROM {table} WHERE kind = ?1 AND given_up_at IS NOT NULL)
                FROM {table}
                WHERE kind = ?1 AND given_up_at IS NULL
            "}))
            .bind(kind.as_str())
            .fetch_one(e)
            .await
            .sqlite_context(format!("failed to count tasks of kind {kind}"))?;
        Ok(TaskStats {
            pending: pending.unsigned_abs(),
            // Negative once the machine's clock was set back.
            oldest_age: oldest_age
                .map(|micros| Duration::from_micros(u64::try_from(micros).unwrap_or_default())),
            given_up: given_up.unsigned_abs(),
        })
    }

    fn written(result: &SqliteQueryResult) -> Written {
        match result.rows_affected() {
            0 => Written::LostClaim,
            _ => Written::Done,
        }
    }

    /// `duration` in whole microseconds, at most a century, so a time moved by it stays
    /// within an `i64`.
    fn micros(duration: Duration) -> i64 {
        const CENTURY: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);
        i64::try_from(duration.min(CENTURY).as_micros())
            .expect("a century fits in i64 microseconds")
    }
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};
    use uima_client_sqlite_sqlx::testing::TestSqlite;
    use uima_core::{HasTransaction as _, Transaction as _};
    use uima_migrations_lock::check_migrations_lock;
    use uima_queue::contract;
    use uima_testing::check;

    use super::*;

    const LEASE: Duration = Duration::from_secs(60);

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct DeleteFile {
        key: String,
    }

    impl Task for DeleteFile {
        const KIND: TaskKind = TaskKind::from_static("delete-file");
    }

    #[tokio::test]
    async fn migrations_are_locked() {
        check_migrations_lock(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations")).await;
    }

    #[tokio::test]
    async fn it_passes_the_contract() {
        let sqlite = TestSqlite::new(&Migrator::DEFAULT).await;
        contract::run_all(async || isolated(&sqlite).await.1).await;

        // The store's own cases, on the directory the contract ran in.

        claims_at_once_never_take_one_task_twice(&sqlite).await;
        a_task_is_added_only_if_its_transaction_commits(&sqlite).await;
        a_trigger_adds_a_task_in_its_transaction(&sqlite).await;
        a_trigger_s_task_is_kept_from_a_temporary_table(&sqlite).await;
        a_trigger_s_task_of_an_invalid_kind_or_payload_fails(&sqlite).await;
        stores_with_two_prefixes_keep_their_tasks_apart(&sqlite).await;
        a_task_keeps_its_last_error(&sqlite).await;
        a_completed_task_s_id_isnt_given_again(&sqlite).await;
    }

    #[test]
    fn an_error_s_text_is_its_chain_without_nuls() {
        let error = anyhow::Error::new(std::io::Error::other("refused\0"))
            .context("failed to send")
            .context("failed to notify");
        check!(error_text(&*error) == "failed to notify: failed to send: refused");
    }

    #[test]
    fn an_error_s_text_is_cut_to_its_most_characters() {
        let text = |error: String| error_text(&std::io::Error::other(error));

        check!(text("檔".repeat(ERROR_LEN)) == "檔".repeat(ERROR_LEN));
        let cut = text("檔".repeat(ERROR_LEN + 1));
        check!(cut == format!("{}…", "檔".repeat(ERROR_LEN - 1)));
        check!(cut.chars().count() == ERROR_LEN);
        // NULs don't count.
        let nuls = format!("{}{}", "\0".repeat(10), "a".repeat(ERROR_LEN));
        check!(text(nuls) == "a".repeat(ERROR_LEN));
    }

    /// An app's migrations.
    fn app() -> Migrator {
        sqlx::migrate!("./testdata/app-migrations")
    }

    /// A store with the prefix `queue` in a database of its own.
    async fn isolated(sqlite: &TestSqlite) -> (SqliteClient, SqliteTaskStore) {
        let sqlite = sqlite.isolated().await;
        let prefix = TablePrefix::new("queue").unwrap();
        // Beside another migrator's, as two crates share a prefix.
        sqlite.migrate_in(&prefix, &app()).await.unwrap();
        sqlite.migrate_in(&prefix, migrator()).await.unwrap();
        let store = SqliteTaskStore::new(sqlite.clone(), &prefix);
        (sqlite, store)
    }

    /// As writes take turns, a claim sees none of the tasks another took.
    async fn claims_at_once_never_take_one_task_twice(sqlite: &TestSqlite) {
        let (_, store) = isolated(sqlite).await;
        for i in 0..50 {
            store.enqueue(&file(&i.to_string())).await.unwrap();
        }

        let claims: Vec<_> = (0..10)
            .map(|_| {
                let store = store.clone();
                tokio::spawn(async move { store.claim(DeleteFile::KIND, 10, LEASE).await })
            })
            .collect();
        let mut ids = Vec::new();
        for claim in claims {
            ids.extend(
                claim
                    .await
                    .unwrap()
                    .unwrap()
                    .iter()
                    .map(|task| task.claim.id),
            );
        }

        ids.sort();
        ids.dedup();
        check!(ids.len() == 50);
    }

    async fn a_task_is_added_only_if_its_transaction_commits(sqlite: &TestSqlite) {
        let (sqlite, store) = isolated(sqlite).await;

        for (key, commit) in [("rolled back", false), ("committed", true)] {
            let tx = sqlite.begin().await.unwrap();
            let mut conn = tx.conn().await.unwrap();
            store.enqueue_on(&mut *conn, &file(key)).await.unwrap();
            drop(conn);
            // Read outside, beside the transaction that holds the write lock.
            check!(stats(&store).await.pending == 0, "before the end");
            if commit {
                tx.commit().await.unwrap();
            } else {
                tx.rollback().await.unwrap();
            }
        }

        check!(claim(&store).await == [file("committed")]);
    }

    async fn a_trigger_adds_a_task_in_its_transaction(sqlite: &TestSqlite) {
        let (sqlite, store) = isolated(sqlite).await;
        with_photos(&sqlite).await;

        for (key, commit) in [("kept", false), ("deleted", true)] {
            let mut tx = sqlite.pool().begin().await.unwrap();
            sqlx::query("DELETE FROM photos WHERE key = ?1")
                .bind(key)
                .execute(&mut *tx)
                .await
                .unwrap();
            if commit {
                tx.commit().await.unwrap();
            } else {
                tx.rollback().await.unwrap();
            }
        }

        check!(claim(&store).await == [file("deleted")]);
    }

    /// Such a table, shadowing the store's on the connection that made it, mustn't get
    /// the trigger's task, which would then go nowhere.
    async fn a_trigger_s_task_is_kept_from_a_temporary_table(sqlite: &TestSqlite) {
        let (sqlite, store) = isolated(sqlite).await;
        with_photos(&sqlite).await;
        let mut conn = sqlite.conn().await.unwrap();
        sqlx::raw_sql(indoc::indoc! {"
            CREATE TEMPORARY TABLE queue_uima_tasks (kind TEXT, payload TEXT);
            DELETE FROM photos WHERE key = 'deleted';
        "})
        .execute(&mut *conn)
        .await
        .unwrap();
        drop(conn);

        check!(claim(&store).await == [file("deleted")]);
    }

    /// As no [`TaskKind`] could claim it, or no [`Task`] read it.
    async fn a_trigger_s_task_of_an_invalid_kind_or_payload_fails(sqlite: &TestSqlite) {
        let (sqlite, store) = isolated(sqlite).await;
        let add = async |kind: &str, payload: &str| {
            sqlx::query("INSERT INTO queue_uima_tasks (kind, payload) VALUES (?1, ?2)")
                .bind(kind.to_owned())
                .bind(payload.to_owned())
                .execute(sqlite.pool())
                .await
        };

        for kind in ["Delete_File", "", "a b", &"a".repeat(TaskKind::MAX_LEN + 1)] {
            check!(add(kind, "{}").await.is_err(), "{kind:?}");
        }
        check!(add("delete-file", "{").await.is_err());
        add(&"a".repeat(TaskKind::MAX_LEN), "{}").await.unwrap();
        add("delete.file-2", "[]").await.unwrap();

        check!(stats(&store).await.pending == 0);
    }

    async fn stores_with_two_prefixes_keep_their_tasks_apart(sqlite: &TestSqlite) {
        let sqlite = sqlite.isolated().await;
        let mut stores = Vec::new();
        for name in ["media", "mail"] {
            let prefix = TablePrefix::new(name).unwrap();
            sqlite.migrate_in(&prefix, migrator()).await.unwrap();
            let store = SqliteTaskStore::new(sqlite.clone(), &prefix);
            store.enqueue(&file(name)).await.unwrap();
            // A trigger adds to its own table too.
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO {name}_uima_tasks (kind, payload) VALUES ('delete-file', '{{"key": "{name}"}}')"#
            )))
            .execute(sqlite.pool())
            .await
            .unwrap();
            stores.push((name, store));
        }

        for (name, store) in stores {
            check!(claim(&store).await == [file(name), file(name)]);
        }
    }

    async fn a_task_keeps_its_last_error(sqlite: &TestSqlite) {
        let (sqlite, store) = isolated(sqlite).await;
        let last_error = async || -> Option<String> {
            sqlx::query_scalar("SELECT last_error FROM queue_uima_tasks")
                .fetch_one(sqlite.pool())
                .await
                .unwrap()
        };
        let failed = |text: &str| std::io::Error::other(text.to_owned());
        store.enqueue(&file("a")).await.unwrap();
        check!(last_error().await == None);

        let held = claim_one(&store).await;
        store
            .retry(&held, Duration::ZERO, &failed("first"))
            .await
            .unwrap();
        check!(last_error().await.as_deref() == Some("first"));

        let lost = held;
        let held = claim_one(&store).await;
        let written = store.give_up(&lost, &failed("lost")).await.unwrap();
        check!(written == Written::LostClaim);
        store.give_up(&held, &failed("second")).await.unwrap();
        check!(last_error().await.as_deref() == Some("second"));
    }

    /// A claim on the task before, from a worker that lost it, must not reach the new
    /// one.
    async fn a_completed_task_s_id_isnt_given_again(sqlite: &TestSqlite) {
        let (_, store) = isolated(sqlite).await;
        store.enqueue(&file("first")).await.unwrap();
        let first = claim_one(&store).await;
        check!(store.complete(&first).await.unwrap() == Written::Done);

        store.enqueue(&file("second")).await.unwrap();
        let second = claim_one(&store).await;
        check!(second.id != first.id);
        check!(store.complete(&first).await.unwrap() == Written::LostClaim);
    }

    /// A `photos` table whose deleted rows' keys a trigger adds as tasks.
    async fn with_photos(sqlite: &SqliteClient) {
        sqlx::raw_sql(indoc::indoc! {"
            CREATE TABLE photos (key TEXT PRIMARY KEY) STRICT;
            INSERT INTO photos VALUES ('kept'), ('deleted');
            CREATE TRIGGER photo_deleted AFTER DELETE ON photos
            BEGIN
              INSERT INTO queue_uima_tasks (kind, payload)
              VALUES ('delete-file', json_object('key', OLD.key));
            END;
        "})
        .execute(sqlite.pool())
        .await
        .unwrap();
    }

    fn file(key: &str) -> DeleteFile {
        DeleteFile {
            key: key.to_owned(),
        }
    }

    /// The claim of the one task that is due.
    async fn claim_one(store: &SqliteTaskStore) -> Claim {
        let claimed = store.claim(DeleteFile::KIND, 10, LEASE).await.unwrap();
        check!(claimed.len() == 1);
        claimed[0].claim
    }

    async fn stats(store: &SqliteTaskStore) -> TaskStats {
        store.stats(DeleteFile::KIND).await.unwrap()
    }

    /// The tasks that are due, claimed.
    async fn claim(store: &SqliteTaskStore) -> Vec<DeleteFile> {
        let mut claimed = store.claim(DeleteFile::KIND, 10, LEASE).await.unwrap();
        claimed.sort_by_key(|task| task.claim.id);
        claimed
            .iter()
            .map(|task| task.payload.read().unwrap())
            .collect()
    }
}
