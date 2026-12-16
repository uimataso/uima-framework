//! [`PostgresTaskStore`], a [`TaskStore`] that keeps tasks in a Postgres table.
//!
//! # Examples
//!
//! An app adds tasks in its transaction by implementing [`TaskQueue`] on it:
//!
//! ```no_run
//! use uima_client_postgres_sqlx::{PostgresClient, PostgresTransaction, Schema};
//! use uima_core::PortResult;
//! use uima_queue::{Task, TaskQueue};
//! use uima_queue_postgres_sqlx::{PostgresTaskStore, migrator};
//!
//! struct Transaction {
//!     postgres: PostgresTransaction,
//!     tasks: PostgresTaskStore,
//! }
//!
//! impl TaskQueue for Transaction {
//!     async fn enqueue<T: Task>(&self, task: &T) -> PortResult<()> {
//!         let mut conn = self.postgres.conn().await?;
//!         self.tasks.enqueue_on(&mut *conn, task).await
//!     }
//! }
//!
//! async fn tasks(postgres: PostgresClient) -> anyhow::Result<PostgresTaskStore> {
//!     let schema = Schema::new("queue")?;
//!     postgres.migrate_in(&schema, migrator()).await?;
//!     Ok(PostgresTaskStore::new(postgres, &schema))
//! }
//! ```
//!
//! # Triggers
//!
//! A trigger adds a task with the schema's function `uima_enqueue_task(kind, payload)`. The payload
//! is `JSON`, not `JSONB`, and isn't checked against the [`Task`] of that kind.
//!
//! ```sql
//! CREATE FUNCTION photo_deleted() RETURNS TRIGGER LANGUAGE plpgsql AS $$
//! BEGIN
//!   PERFORM queue.uima_enqueue_task('delete-file', json_build_object('key', OLD.key));
//!   RETURN NULL;
//! END
//! $$;
//!
//! CREATE TRIGGER photo_deleted AFTER DELETE ON photos
//! FOR EACH ROW EXECUTE FUNCTION photo_deleted();
//! ```
//!
//! # Failures
//!
//! A task keeps what it failed with last in `last_error`, as its error and the error's causes
//! joined by `: `, without NULs, and cut to 2048 characters. A given-up task stays until it is
//! deleted, or is due again once `given_up_at` is null.
//!
//! ```sql
//! SELECT id, kind, attempt, given_up_at, last_error FROM queue.uima_tasks
//! WHERE given_up_at IS NOT NULL;
//!
//! UPDATE queue.uima_tasks SET given_up_at = NULL, due_at = now() WHERE id = 42;
//! ```

use std::error::Error;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::Context as _;
use sqlx::PgExecutor;
use sqlx::migrate::Migrator;
use uima_client_postgres_sqlx::{PgContext as _, PostgresClient, Schema};
use uima_core::PortResult;
use uima_queue::{
    Claim, ClaimedTask, Payload, Task, TaskId, TaskKind, TaskQueue, TaskStats, TaskStore, Written,
};

/// The migrations that make the `uima_tasks` table, to run with [`PostgresClient::migrate_in`].
///
/// Running instances of the release before keep working after a later release's migrations, but
/// can't start again.
pub fn migrator() -> &'static Migrator {
    static MIGRATOR: LazyLock<Migrator> = LazyLock::new(|| {
        let mut migrator = sqlx::migrate!("./migrations");
        migrator.dangerous_set_table_name("_uima_queue_migrations");
        migrator
    });
    &MIGRATOR
}

/// A [`TaskStore`] on the `uima_tasks` table of a schema, which [`migrator`] makes.
///
/// As a [`TaskQueue`] it adds a task on a connection of its own, outside any transaction. For one
/// inside, use [`enqueue_on`](Self::enqueue_on).
#[derive(Debug, Clone)]
pub struct PostgresTaskStore {
    postgres: PostgresClient,
    /// `uima_tasks` in its schema.
    table: Arc<str>,
}

impl PostgresTaskStore {
    /// A store on `postgres`, in `schema`, where [`migrator`] must have run.
    pub fn new(postgres: PostgresClient, schema: &Schema) -> Self {
        Self {
            postgres,
            table: schema.table("uima_tasks").into(),
        }
    }

    /// Adds `task` on `e`, such as a transaction's connection.
    pub async fn enqueue_on<'c, T: Task>(
        &self,
        e: impl PgExecutor<'c>,
        task: &T,
    ) -> PortResult<()> {
        query::insert(e, &self.table, T::KIND, &Payload::of(task)?).await
    }
}

impl TaskQueue for PostgresTaskStore {
    async fn enqueue<T: Task>(&self, task: &T) -> PortResult<()> {
        self.enqueue_on(self.postgres.pool(), task).await
    }
}

impl TaskStore for PostgresTaskStore {
    async fn claim(
        &self,
        kind: TaskKind,
        limit: u32,
        lease: Duration,
    ) -> PortResult<Vec<ClaimedTask>> {
        query::claim(self.postgres.pool(), &self.table, kind, limit, lease).await
    }

    async fn complete(&self, claim: &Claim) -> PortResult<Written> {
        query::delete(self.postgres.pool(), &self.table, claim).await
    }

    async fn retry(
        &self,
        claim: &Claim,
        delay: Duration,
        error: &(dyn Error + Send + Sync),
    ) -> PortResult<Written> {
        let error = error_text(error);
        query::set_due(self.postgres.pool(), &self.table, claim, delay, &error).await
    }

    async fn give_up(
        &self,
        claim: &Claim,
        error: &(dyn Error + Send + Sync),
    ) -> PortResult<Written> {
        let error = error_text(error);
        query::set_given_up(self.postgres.pool(), &self.table, claim, &error).await
    }

    async fn stats(&self, kind: TaskKind) -> PortResult<TaskStats> {
        query::stats(self.postgres.pool(), &self.table, kind).await
    }
}

/// The most characters of an error a task keeps.
const ERROR_LEN: usize = 2048;

/// `error` and its causes, joined by `: `, without the NULs a `TEXT` can't hold, and cut to
/// [`ERROR_LEN`] characters, the last of them a `…` when cut.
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
    use sqlx::postgres::PgQueryResult;

    use super::*;

    // Each read says in its `WHERE` whether `given_up_at` is null, which the table's indexes
    // go by.
    //
    // `table` is a quoted schema and a fixed name, never input.

    /// Adds a task of `kind` to `table`.
    pub async fn insert<'c>(
        e: impl PgExecutor<'c>,
        table: &str,
        kind: TaskKind,
        payload: &Payload,
    ) -> PortResult<()> {
        sqlx::query(AssertSqlSafe(format!(
            "INSERT INTO {table} (kind, payload) VALUES ($1, $2::json)"
        )))
        .bind(kind.as_str())
        .bind(payload.as_json())
        .execute(e)
        .await
        .pg_context(format!("failed to add a task of kind {kind}"))?;
        Ok(())
    }

    /// Takes up to `limit` due tasks of `kind` in `table`, skipping those another claim is taking.
    pub async fn claim<'c>(
        e: impl PgExecutor<'c>,
        table: &str,
        kind: TaskKind,
        limit: u32,
        lease: Duration,
    ) -> PortResult<Vec<ClaimedTask>> {
        // `now()`, unlike `clock_timestamp()`, lets the index find what is due.
        let rows: Vec<(i64, i64, String)> = sqlx::query_as(AssertSqlSafe(formatdoc! {"
            WITH due AS MATERIALIZED (
              SELECT id FROM {table}
              WHERE kind = $1 AND due_at <= now() AND given_up_at IS NULL
              ORDER BY due_at, id
              LIMIT $2
              FOR UPDATE SKIP LOCKED
            )
            UPDATE {table} AS task
            SET attempt = attempt + 1,
              due_at = clock_timestamp() + $3 * interval '1 microsecond'
            FROM due
            WHERE task.id = due.id
            RETURNING task.id, task.attempt, task.payload::text
        "}))
        .bind(kind.as_str())
        .bind(i64::from(limit))
        .bind(micros(lease))
        .fetch_all(e)
        .await
        .pg_context(format!("failed to claim tasks of kind {kind}"))?;

        let mut claimed = Vec::with_capacity(rows.len());
        for (id, attempt, payload) in rows {
            let claim = Claim {
                id: TaskId::new(id).context("invalid task id in postgres")?,
                attempt: u32::try_from(attempt).context("invalid task attempt in postgres")?,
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
        e: impl PgExecutor<'c>,
        table: &str,
        claim: &Claim,
    ) -> PortResult<Written> {
        let deleted = sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE id = $1 AND attempt = $2 AND given_up_at IS NULL"
        )))
        .bind(claim.id.get())
        .bind(i64::from(claim.attempt))
        .execute(e)
        .await
        .pg_context(format!("failed to complete task {}", claim.id))?;
        Ok(written(&deleted))
    }

    /// Makes the task of `claim` in `table` due after `delay`, with `error`.
    pub async fn set_due<'c>(
        e: impl PgExecutor<'c>,
        table: &str,
        claim: &Claim,
        delay: Duration,
        error: &str,
    ) -> PortResult<Written> {
        let updated = sqlx::query(AssertSqlSafe(formatdoc! {"
            UPDATE {table}
            SET due_at = clock_timestamp() + $3 * interval '1 microsecond', last_error = $4
            WHERE id = $1 AND attempt = $2 AND given_up_at IS NULL
        "}))
        .bind(claim.id.get())
        .bind(i64::from(claim.attempt))
        .bind(micros(delay))
        .bind(error)
        .execute(e)
        .await
        .pg_context(format!("failed to retry task {}", claim.id))?;
        Ok(written(&updated))
    }

    /// Gives up the task of `claim` in `table`, with `error`.
    pub async fn set_given_up<'c>(
        e: impl PgExecutor<'c>,
        table: &str,
        claim: &Claim,
        error: &str,
    ) -> PortResult<Written> {
        let updated = sqlx::query(AssertSqlSafe(formatdoc! {"
            UPDATE {table}
            SET given_up_at = clock_timestamp(), last_error = $3
            WHERE id = $1 AND attempt = $2 AND given_up_at IS NULL
        "}))
        .bind(claim.id.get())
        .bind(i64::from(claim.attempt))
        .bind(error)
        .execute(e)
        .await
        .pg_context(format!("failed to give up task {}", claim.id))?;
        Ok(written(&updated))
    }

    /// What `table` keeps of `kind`.
    pub async fn stats<'c>(
        e: impl PgExecutor<'c>,
        table: &str,
        kind: TaskKind,
    ) -> PortResult<TaskStats> {
        let (pending, oldest_age, given_up): (i64, Option<i64>, i64) =
            sqlx::query_as(AssertSqlSafe(formatdoc! {"
                SELECT
                  count(*),
                  (extract(epoch FROM clock_timestamp() - min(added_at)) * 1000000)::int8,
                  (SELECT count(*) FROM {table} WHERE kind = $1 AND given_up_at IS NOT NULL)
                FROM {table}
                WHERE kind = $1 AND given_up_at IS NULL
            "}))
            .bind(kind.as_str())
            .fetch_one(e)
            .await
            .pg_context(format!("failed to count tasks of kind {kind}"))?;
        Ok(TaskStats {
            pending: pending.unsigned_abs(),
            // Negative once the database's clock was set back.
            oldest_age: oldest_age
                .map(|micros| Duration::from_micros(u64::try_from(micros).unwrap_or_default())),
            given_up: given_up.unsigned_abs(),
        })
    }

    fn written(result: &PgQueryResult) -> Written {
        match result.rows_affected() {
            0 => Written::LostClaim,
            _ => Written::Done,
        }
    }

    /// `duration` in whole microseconds, the finest an `interval` keeps, at most a century, which a
    /// `timestamptz` can be moved by.
    fn micros(duration: Duration) -> i64 {
        const CENTURY: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);
        i64::try_from(duration.min(CENTURY).as_micros())
            .expect("a century fits in i64 microseconds")
    }
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};
    use uima_client_postgres_sqlx::testing::{TestPostgres, check_migrations_lock};
    use uima_core::{HasUnitOfWork as _, UnitOfWork as _};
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
        let postgres = TestPostgres::start(&app()).await;
        contract::run_all(async || isolated(&postgres).await.1).await;

        // The store's own cases, on the server the contract ran on.

        a_task_is_added_only_if_its_transaction_commits(&postgres).await;
        a_trigger_adds_a_task_in_its_transaction(&postgres).await;
        claims_skip_a_task_another_is_taking(&postgres).await;
        a_trigger_s_task_is_kept_from_a_temporary_table(&postgres).await;
        a_trigger_s_task_of_an_invalid_kind_fails(&postgres).await;
        stores_in_two_schemas_keep_their_tasks_apart(&postgres).await;
        a_task_keeps_its_last_error_and_revives_by_its_docs(&postgres).await;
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

    /// A store in the schema `queue` of a database of its own.
    async fn isolated(postgres: &TestPostgres) -> (PostgresClient, PostgresTaskStore) {
        let postgres = postgres.isolated().await;
        let schema = Schema::new("queue").unwrap();
        // Beside another migrator's, as two crates share a schema.
        postgres.migrate_in(&schema, &app()).await.unwrap();
        postgres.migrate_in(&schema, migrator()).await.unwrap();
        let store = PostgresTaskStore::new(postgres.clone(), &schema);
        (postgres, store)
    }

    async fn a_task_is_added_only_if_its_transaction_commits(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;

        for (key, commit) in [("rolled back", false), ("committed", true)] {
            let tx = postgres.begin().await.unwrap();
            let mut conn = tx.conn().await.unwrap();
            store.enqueue_on(&mut *conn, &file(key)).await.unwrap();
            drop(conn);
            check!(claim(&store).await == [], "before the end");
            if commit {
                tx.commit().await.unwrap();
            } else {
                tx.rollback().await.unwrap();
            }
        }

        check!(claim(&store).await == [file("committed")]);
    }

    async fn a_trigger_adds_a_task_in_its_transaction(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;
        sqlx::raw_sql(indoc::indoc! {"
            CREATE TABLE photos (key TEXT PRIMARY KEY);
            INSERT INTO photos VALUES ('kept'), ('deleted');
            CREATE FUNCTION photo_deleted() RETURNS TRIGGER LANGUAGE plpgsql AS $$
            BEGIN
              PERFORM queue.uima_enqueue_task('delete-file', json_build_object('key', OLD.key));
              RETURN NULL;
            END
            $$;
            CREATE TRIGGER photo_deleted AFTER DELETE ON photos
            FOR EACH ROW EXECUTE FUNCTION photo_deleted();
        "})
        .execute(postgres.pool())
        .await
        .unwrap();

        for (key, commit) in [("kept", false), ("deleted", true)] {
            let mut tx = postgres.pool().begin().await.unwrap();
            sqlx::query("DELETE FROM photos WHERE key = $1")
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

    async fn claims_skip_a_task_another_is_taking(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;
        store.enqueue(&file("taken")).await.unwrap();
        store.enqueue(&file("free")).await.unwrap();

        let mut tx = postgres.pool().begin().await.unwrap();
        let taken = query::claim(&mut *tx, &store.table, DeleteFile::KIND, 1, LEASE).await;
        check!(taken.unwrap().len() == 1);

        check!(claim(&store).await == [file("free")]);
    }

    /// Such a table's triggers would run as the owner of a `SECURITY DEFINER` function that adds
    /// the task.
    async fn a_trigger_s_task_is_kept_from_a_temporary_table(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;
        let mut conn = postgres.conn().await.unwrap();
        sqlx::raw_sql(indoc::indoc! {r#"
            CREATE TEMPORARY TABLE uima_tasks (kind TEXT, payload JSON);
            SELECT queue.uima_enqueue_task('delete-file', '{"key": "a"}');
        "#})
        .execute(&mut *conn)
        .await
        .unwrap();

        check!(claim(&store).await == [file("a")]);
    }

    /// As no [`TaskKind`] could claim it.
    async fn a_trigger_s_task_of_an_invalid_kind_fails(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;

        for kind in ["Delete_File", "", &"a".repeat(TaskKind::MAX_LEN + 1)] {
            let added = sqlx::query("SELECT queue.uima_enqueue_task($1, '{}')")
                .bind(kind)
                .execute(postgres.pool())
                .await;
            check!(added.is_err(), "{kind:?}");
        }
        let longest = "a".repeat(TaskKind::MAX_LEN);
        sqlx::query("SELECT queue.uima_enqueue_task($1, '{}')")
            .bind(&longest)
            .execute(postgres.pool())
            .await
            .unwrap();

        check!(store.stats(DeleteFile::KIND).await.unwrap().pending == 0);
    }

    async fn stores_in_two_schemas_keep_their_tasks_apart(postgres: &TestPostgres) {
        let postgres = postgres.isolated().await;
        let mut stores = Vec::new();
        for name in ["media", "mail"] {
            let schema = Schema::new(name).unwrap();
            postgres.migrate_in(&schema, migrator()).await.unwrap();
            let store = PostgresTaskStore::new(postgres.clone(), &schema);
            store.enqueue(&file(name)).await.unwrap();
            // Its function adds to its own table too.
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                r#"SELECT {name}.uima_enqueue_task('delete-file', '{{"key": "{name}"}}')"#
            )))
            .execute(postgres.pool())
            .await
            .unwrap();
            stores.push((name, store));
        }

        for (name, store) in stores {
            check!(claim(&store).await == [file(name), file(name)]);
        }
    }

    async fn a_task_keeps_its_last_error_and_revives_by_its_docs(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;
        let last_error = async || -> Option<String> {
            sqlx::query_scalar("SELECT last_error FROM queue.uima_tasks")
                .fetch_one(postgres.pool())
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
        check!(claim(&store).await == []);

        sqlx::query("UPDATE queue.uima_tasks SET given_up_at = NULL, due_at = now() WHERE id = $1")
            .bind(held.id.get())
            .execute(postgres.pool())
            .await
            .unwrap();
        check!(claim(&store).await == [file("a")]);
    }

    fn file(key: &str) -> DeleteFile {
        DeleteFile {
            key: key.to_owned(),
        }
    }

    /// The claim of the one task that is due.
    async fn claim_one(store: &PostgresTaskStore) -> Claim {
        let claimed = store.claim(DeleteFile::KIND, 10, LEASE).await.unwrap();
        check!(claimed.len() == 1);
        claimed[0].claim
    }

    /// The tasks that are due, claimed.
    async fn claim(store: &PostgresTaskStore) -> Vec<DeleteFile> {
        let claimed = store.claim(DeleteFile::KIND, 10, LEASE).await.unwrap();
        claimed
            .iter()
            .map(|task| task.payload.read().unwrap())
            .collect()
    }
}
