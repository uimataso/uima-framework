//! [`SqliteContext`], which turns a sqlx error into a [`Failure`] or a port's
//! outcome.

use std::fmt;

use sqlx::error::DatabaseError;
use uima_core::{Failure, FailureKind, PortError, PortResult};

/// SQLite's result code for a lock another connection held past `busy_timeout`.
const BUSY: i32 = 5;
/// SQLite's result code for running out of memory.
const NOMEM: i32 = 7;
/// SQLite's extended result code for a read transaction that can't become a write
/// one, since another connection wrote after it read.
const BUSY_SNAPSHOT: i32 = BUSY | (2 << 8);

/// Turns a sqlx error into a [`Failure`] of the kind its cause shows, or into an
/// outcome of the port's contract, so a port returns what happened without its
/// callers depending on sqlx.
///
/// SQLite names no constraint in its errors, so a contract tells them apart by
/// [`kind`](DatabaseError::kind). A statement with two foreign keys that may fail
/// can't tell which one failed, so check the referenced rows first.
///
/// ```no_run
/// # #[derive(Debug)]
/// # enum MemberError { NoGroup }
/// # async fn run(pool: &sqlx::SqlitePool) -> uima_core::PortResult<(), MemberError> {
/// use sqlx::error::ErrorKind;
/// use uima_client_sqlite_sqlx::SqliteContext as _;
///
/// sqlx::query("DELETE FROM sessions")
///     .execute(pool)
///     .await
///     .sqlite_context("failed to delete the sessions")?;
///
/// sqlx::query("INSERT INTO members (group_id) VALUES (7)")
///     .execute(pool)
///     .await
///     .sqlite_contract("failed to add the member", |error| match error.kind() {
///         ErrorKind::ForeignKeyViolation => Some(MemberError::NoGroup),
///         _ => None,
///     })?;
/// # Ok(())
/// # }
/// ```
pub trait SqliteContext<T> {
    /// The error wrapped in `context`, with the [`FailureKind`] its cause shows.
    ///
    /// # Errors
    ///
    /// Fails with that [`Failure`] when `self` is an error.
    fn sqlite_context<C>(self, context: C) -> Result<T, Failure>
    where
        C: fmt::Display + Send + Sync + 'static;

    /// The outcome `contract` gives for SQLite's error, or else the error as
    /// [`sqlite_context`](Self::sqlite_context) gives it.
    ///
    /// `contract` sees only an error SQLite returned.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Contract`] when `contract` gives an outcome, and with
    /// [`PortError::Failed`] for any other error.
    fn sqlite_contract<C, E>(
        self,
        context: C,
        contract: impl FnOnce(&dyn DatabaseError) -> Option<E>,
    ) -> PortResult<T, E>
    where
        C: fmt::Display + Send + Sync + 'static;
}

impl<T> SqliteContext<T> for Result<T, sqlx::Error> {
    fn sqlite_context<C>(self, context: C) -> Result<T, Failure>
    where
        C: fmt::Display + Send + Sync + 'static,
    {
        self.map_err(|error| failure(error).context(context))
    }

    fn sqlite_contract<C, E>(
        self,
        context: C,
        contract: impl FnOnce(&dyn DatabaseError) -> Option<E>,
    ) -> PortResult<T, E>
    where
        C: fmt::Display + Send + Sync + 'static,
    {
        self.map_err(|error| match error.as_database_error().and_then(contract) {
            Some(outcome) => PortError::Contract(outcome),
            None => failure(error).context(context).into(),
        })
    }
}

/// `error` as a [`Failure`] of the kind its cause shows.
pub(crate) fn failure(error: sqlx::Error) -> Failure {
    Failure::new(kind(&error), error)
}

/// What `error` shows happened, by its result code when SQLite returned one.
fn kind(error: &sqlx::Error) -> FailureKind {
    match error {
        sqlx::Error::PoolTimedOut => FailureKind::Timeout,
        sqlx::Error::PoolClosed => FailureKind::Unavailable,
        sqlx::Error::Database(error) => {
            // sqlx gives SQLite's extended result code, whose low byte is the primary one.
            let Some(code) = error.code().and_then(|code| code.parse::<i32>().ok()) else {
                return FailureKind::Other;
            };
            match (code, code & 0xff) {
                (BUSY_SNAPSHOT, _) => FailureKind::Conflict,
                (_, BUSY) => FailureKind::Timeout,
                (_, NOMEM) => FailureKind::Unavailable,
                _ => FailureKind::Other,
            }
        }
        _ => FailureKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::error::Error as StdError;

    use uima_testing::{assert, check};

    use super::*;

    /// An error SQLite returned with the extended result code `code`.
    #[derive(Debug)]
    struct Returned {
        code: i32,
    }

    impl fmt::Display for Returned {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "(code: {}) returned", self.code)
        }
    }

    impl StdError for Returned {}

    impl DatabaseError for Returned {
        fn message(&self) -> &str {
            "returned"
        }

        fn code(&self) -> Option<Cow<'_, str>> {
            Some(self.code.to_string().into())
        }

        fn as_error(&self) -> &(dyn StdError + Send + Sync + 'static) {
            self
        }

        fn as_error_mut(&mut self) -> &mut (dyn StdError + Send + Sync + 'static) {
            self
        }

        fn into_error(self: Box<Self>) -> Box<dyn StdError + Send + Sync + 'static> {
            self
        }

        fn kind(&self) -> sqlx::error::ErrorKind {
            sqlx::error::ErrorKind::Other
        }
    }

    fn returned(code: i32) -> sqlx::Error {
        sqlx::Error::Database(Box::new(Returned { code }))
    }

    #[test]
    fn each_result_code_takes_its_kind() {
        for (code, kind) in [
            // SQLITE_BUSY, and its extended codes but SQLITE_BUSY_SNAPSHOT
            (5, FailureKind::Timeout),
            (5 | (1 << 8), FailureKind::Timeout),
            (5 | (3 << 8), FailureKind::Timeout),
            (5 | (2 << 8), FailureKind::Conflict),
            // SQLITE_NOMEM
            (7, FailureKind::Unavailable),
            // SQLITE_LOCKED, SQLITE_IOERR and SQLITE_IOERR_WRITE, SQLITE_CORRUPT, SQLITE_FULL,
            // SQLITE_CANTOPEN, SQLITE_CONSTRAINT_UNIQUE
            (6, FailureKind::Other),
            (10, FailureKind::Other),
            (10 | (3 << 8), FailureKind::Other),
            (11, FailureKind::Other),
            (13, FailureKind::Other),
            (14, FailureKind::Other),
            (19 | (8 << 8), FailureKind::Other),
        ] {
            check!(failure(returned(code)).kind() == kind, "{code}");
        }
    }

    #[test]
    fn waiting_for_a_connection_too_long_is_a_timeout_and_a_closed_pool_is_unavailable() {
        check!(failure(sqlx::Error::PoolTimedOut).kind() == FailureKind::Timeout);
        check!(failure(sqlx::Error::PoolClosed).kind() == FailureKind::Unavailable);
        check!(failure(sqlx::Error::RowNotFound).kind() == FailureKind::Other);
    }

    #[test]
    fn a_contract_leaves_an_error_sqlite_didnt_return_as_a_failure() {
        let mut asked = false;
        let result = Err::<(), _>(sqlx::Error::PoolTimedOut).sqlite_contract("failed", |_| {
            asked = true;
            Some(())
        });

        check!(!asked);
        assert!(let Err(PortError::Failed(error)) = result);
        check!(error.kind() == FailureKind::Timeout);
    }

    #[test]
    fn the_context_wraps_the_cause() {
        let failure = Err::<(), _>(sqlx::Error::PoolTimedOut)
            .sqlite_context("failed to delete the sessions")
            .unwrap_err();

        check!(failure.to_string() == "failed to delete the sessions");
        check!(failure.kind() == FailureKind::Timeout);
        let cause = std::error::Error::source(&failure).unwrap().to_string();
        check!(cause.contains("pool timed out"));
    }

    #[cfg(feature = "testing")]
    mod with_a_file {
        use std::time::Duration;

        use sqlx::error::ErrorKind;
        use uima_testing::{assert, check};

        use super::*;
        use crate::testing::{TestSqlite, test_migrator};
        use crate::{BusyTimeout, Sqlite, SqliteConfig};

        #[tokio::test]
        async fn errors_take_their_causes_kind_or_the_contracts_error() {
            let sqlite = TestSqlite::new(&test_migrator().await).await;

            a_contract_maps_the_errors_it_names_and_leaves_the_rest_as_failures(&sqlite).await;
            a_write_lock_held_past_the_busy_timeout_is_a_timeout(&sqlite).await;
            a_read_that_cant_become_a_write_is_a_conflict(&sqlite).await;
        }

        #[derive(Debug, PartialEq)]
        enum MemberError {
            NoGroup,
        }

        async fn add_member(sqlite: &Sqlite) -> PortResult<(), MemberError> {
            sqlx::query("INSERT INTO members (group_id) VALUES (7)")
                .execute(sqlite.pool())
                .await
                .sqlite_contract("failed to add the member", |error| match error.kind() {
                    ErrorKind::ForeignKeyViolation => Some(MemberError::NoGroup),
                    _ => None,
                })?;
            Ok(())
        }

        async fn a_contract_maps_the_errors_it_names_and_leaves_the_rest_as_failures(
            sqlite: &TestSqlite,
        ) {
            let sqlite = sqlite.isolated().await;
            sqlx::raw_sql(
                "CREATE TABLE groups (id INTEGER PRIMARY KEY); \
                 CREATE TABLE members (group_id INTEGER REFERENCES groups, UNIQUE (group_id))",
            )
            .execute(sqlite.pool())
            .await
            .unwrap();

            check!(let Err(PortError::Contract(MemberError::NoGroup)) = add_member(&sqlite).await);

            sqlx::raw_sql("INSERT INTO groups VALUES (7); INSERT INTO members VALUES (7)")
                .execute(sqlite.pool())
                .await
                .unwrap();

            let result = add_member(&sqlite).await;
            assert!(let Err(PortError::Failed(error)) = result);
            check!(error.to_string() == "failed to add the member");
            check!(error.kind() == FailureKind::Other);
        }

        async fn a_write_lock_held_past_the_busy_timeout_is_a_timeout(sqlite: &TestSqlite) {
            let config = SqliteConfig {
                busy_timeout: BusyTimeout::new(Duration::from_millis(200)).unwrap(),
                ..SqliteConfig::default()
            };
            let sqlite = sqlite.isolated_with(&config).await;

            let mut holder = sqlite.pool().begin_with("BEGIN IMMEDIATE").await.unwrap();
            sqlx::query("INSERT INTO users (id, name) VALUES (1, 'uima')")
                .execute(&mut *holder)
                .await
                .unwrap();
            let error = sqlx::query("INSERT INTO users (id, name) VALUES (2, 'other')")
                .execute(sqlite.pool())
                .await
                .unwrap_err();

            check!(failure(error).kind() == FailureKind::Timeout);
        }

        async fn a_read_that_cant_become_a_write_is_a_conflict(sqlite: &TestSqlite) {
            let sqlite = sqlite.isolated().await;

            // A deferred transaction that has read, which a write elsewhere then makes stale.
            let mut reader = sqlite.pool().begin().await.unwrap();
            sqlx::query("SELECT count(*) FROM users")
                .execute(&mut *reader)
                .await
                .unwrap();
            sqlx::query("INSERT INTO users (id, name) VALUES (1, 'uima')")
                .execute(sqlite.pool())
                .await
                .unwrap();
            let error = sqlx::query("INSERT INTO users (id, name) VALUES (2, 'other')")
                .execute(&mut *reader)
                .await
                .unwrap_err();

            check!(failure(error).kind() == FailureKind::Conflict);
        }
    }
}
