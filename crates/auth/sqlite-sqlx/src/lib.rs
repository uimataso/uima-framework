//! [`SqliteRefreshTokenStore`], a [`RefreshTokenStore`] that keeps sign-ins in
//! SQLite tables.
//!
//! # Examples
//!
//! An app issues and revokes on its own transaction, so a new user's first sign-in
//! or a password change commits with the rest of it, by implementing
//! [`RefreshTokenIssuer`] on the transaction as on its pool, each method on a
//! [`RefreshTokenManager`] on the store [`on`](SqliteRefreshTokenStore::on) the
//! transaction. It serves [`RefreshTokenRotator`] from its pool's context only:
//!
//! [`RefreshTokenIssuer`]: uima_auth::refresh::RefreshTokenIssuer
//! [`RefreshTokenRotator`]: uima_auth::refresh::RefreshTokenRotator
//! [`RefreshTokenManager`]: uima_auth::refresh::RefreshTokenManager
//!
//! ```no_run
//! use std::fmt::Display;
//! use std::str::FromStr;
//!
//! use uima_auth::refresh::{
//!     HasRefreshTokenIssuer, HasRefreshTokenRotator, IssuedRefreshToken, PurgeJob, RefreshIdleTtl,
//!     RefreshToken, RefreshTokenIssuer, RefreshTokenManager, RefreshTokenRotator, Revoked,
//! };
//! use uima_auth_sqlite_sqlx::{SqliteRefreshTokenStore, migrator};
//! use uima_client_sqlite_sqlx::{SqliteClient, SqliteTransaction, TablePrefix};
//! use uima_core::Failure;
//! use uima_port_macro::HasPort;
//! use uima_time::jiff::Timestamp;
//!
//! const IDLE: RefreshIdleTtl = RefreshIdleTtl::from_secs(30 * 24 * 60 * 60);
//!
//! #[derive(HasPort)]
//! struct App {
//!     #[has_port(RefreshTokenIssuer, RefreshTokenRotator)]
//!     sign_ins: RefreshTokenManager<SqliteRefreshTokenStore>,
//! }
//!
//! struct Transaction {
//!     sqlite: SqliteTransaction,
//!     sign_ins: SqliteRefreshTokenStore,
//! }
//!
//! impl Transaction {
//!     fn issuer(&self) -> RefreshTokenManager<SqliteRefreshTokenStore<&SqliteTransaction>> {
//!         RefreshTokenManager::new(self.sign_ins.on(&self.sqlite), IDLE)
//!     }
//! }
//!
//! impl RefreshTokenIssuer for Transaction {
//!     async fn issue<T: Display + FromStr + Sync>(
//!         &self,
//!         subject: &T,
//!         now: Timestamp,
//!     ) -> Result<IssuedRefreshToken, Failure> {
//!         self.issuer().issue(subject, now).await
//!     }
//!
//!     async fn revoke<T: FromStr + Send>(
//!         &self,
//!         token: &RefreshToken,
//!     ) -> Result<Option<Revoked<T>>, Failure> {
//!         self.issuer().revoke(token).await
//!     }
//!
//!     async fn revoke_subject<T: Display + Sync>(&self, subject: &T) -> Result<u64, Failure> {
//!         self.issuer().revoke_subject(subject).await
//!     }
//! }
//!
//! async fn app(sqlite: SqliteClient) -> anyhow::Result<App> {
//!     let prefix = TablePrefix::new("auth_users")?;
//!     sqlite.migrate_in(&prefix, migrator()).await?;
//!     let sign_ins = SqliteRefreshTokenStore::new(sqlite, &prefix);
//!
//!     // Run by a `uima_worker::periodic::Runner`.
//!     let purge = PurgeJob::new("purge-user-sign-ins", sign_ins.clone());
//!     Ok(App {
//!         sign_ins: RefreshTokenManager::new(sign_ins, IDLE),
//!     })
//! }
//! ```

use std::sync::{Arc, LazyLock};

use sqlx::SqliteConnection;
use sqlx::migrate::Migrator;
use uima_auth::refresh::{
    Family, FamilyUid, Found, NewFamily, RefreshTokenStore, Rotation, Subject, TokenHash, Written,
};
use uima_client_sqlite_sqlx::{SqliteClient, SqliteContext as _, SqliteTransaction, TablePrefix};
use uima_core::{Failure, FailureKind, PortResult, Uuid};
use uima_time::jiff::Timestamp;

#[cfg(test)]
mod tests;

/// How many sign-ins a purge deletes at most. Few, since a sign-in has any number
/// of tokens, and every other write waits for the statement.
const PURGE_BATCH: u64 = 10;

/// The migrations that make the `uima_refresh_families` and `uima_refresh_tokens`
/// tables, to run with [`SqliteClient::migrate_in`].
///
/// Running instances of the release before keep working after a later release's
/// migrations, but can't start again.
pub fn migrator() -> &'static Migrator {
    static MIGRATOR: LazyLock<Migrator> = LazyLock::new(|| {
        let mut migrator = sqlx::migrate!("./migrations");
        migrator.dangerous_set_table_name("_uima_auth_migrations");
        migrator
    });
    &MIGRATOR
}

/// A [`RefreshTokenStore`] on the tables that [`migrator`] makes with a prefix,
/// writing on `P`, the pool or, from [`on`](Self::on), a transaction.
#[derive(Debug, Clone)]
pub struct SqliteRefreshTokenStore<P = SqliteClient> {
    sqlite: P,
    tables: Arc<Tables>,
}

impl SqliteRefreshTokenStore {
    /// A store on `sqlite`, with `prefix`, where [`migrator`] must have run.
    pub fn new(sqlite: SqliteClient, prefix: &TablePrefix) -> Self {
        Self {
            sqlite,
            tables: Arc::new(Tables {
                families: prefix.table("uima_refresh_families"),
                tokens: prefix.table("uima_refresh_tokens"),
            }),
        }
    }

    /// The store on `tx`, whose writes commit or roll back with it.
    ///
    /// `tx` holds the database's write lock until it ends, so a refresh on the pool
    /// waits until then, and fails once that is longer than `busy_timeout`; write
    /// sign-ins last before committing.
    pub fn on<'t>(
        &self,
        tx: &'t SqliteTransaction,
    ) -> SqliteRefreshTokenStore<&'t SqliteTransaction> {
        SqliteRefreshTokenStore {
            sqlite: tx,
            tables: self.tables.clone(),
        }
    }
}

/// The store's methods on `$store`, whose `sqlite` lends a connection with `conn`,
/// alike on the pool and a transaction.
macro_rules! store_on {
    ($store:ty) => {
        impl RefreshTokenStore for $store {
            async fn create(&self, family: &NewFamily, token: &TokenHash) -> PortResult<()> {
                query::create(&mut *self.sqlite.conn().await?, &self.tables, family, token).await
            }

            async fn find(&self, token: &TokenHash) -> PortResult<Option<Found>> {
                query::find(&mut *self.sqlite.conn().await?, &self.tables, token).await
            }

            async fn rotate(&self, rotation: &Rotation) -> PortResult<Written> {
                query::rotate(&mut *self.sqlite.conn().await?, &self.tables, rotation).await
            }

            async fn add(
                &self,
                family: FamilyUid,
                generation: u32,
                token: &TokenHash,
            ) -> PortResult<Written> {
                query::add(
                    &mut *self.sqlite.conn().await?,
                    &self.tables,
                    family,
                    generation,
                    token,
                )
                .await
            }

            async fn revoke(&self, family: FamilyUid) -> PortResult<()> {
                query::revoke(&mut *self.sqlite.conn().await?, &self.tables, family).await
            }

            async fn revoke_subject(&self, subject: &Subject) -> PortResult<u64> {
                query::revoke_subject(&mut *self.sqlite.conn().await?, &self.tables, subject).await
            }

            async fn purge(&self, now: Timestamp) -> PortResult<u64> {
                // Writes take turns, so every sign-in it finds ended is still there to delete.
                let mut conn = self.sqlite.conn().await?;
                query::purge(&mut *conn, &self.tables, now, PURGE_BATCH).await
            }
        }
    };
}

store_on!(SqliteRefreshTokenStore);
store_on!(SqliteRefreshTokenStore<&SqliteTransaction>);

/// The tables with their prefix, for a statement to name them by.
#[derive(Debug)]
struct Tables {
    families: String,
    tokens: String,
}

mod query {
    use indoc::formatdoc;
    use sqlx::{AssertSqlSafe, Connection as _};

    use super::*;

    // The tables are each a checked prefix and a fixed name, never input.
    //
    // A write of two statements runs them in a transaction of its own, which is a savepoint on a
    // connection already in one, so a failed second statement leaves nothing of the first.

    /// When a family ends, the sooner of its idle and its max expiry, as the index has
    /// it.
    const ENDS_AT: &str = "min(idle_expires_at, ifnull(expires_at, idle_expires_at))";

    /// Keeps `family` at generation 0 with `token`.
    pub async fn create(
        conn: &mut SqliteConnection,
        tables: &Tables,
        family: &NewFamily,
        token: &TokenHash,
    ) -> PortResult<()> {
        let Tables { families, tokens } = tables;
        let failed = || format!("failed to create the sign-in {}", family.uid);
        let mut tx = conn.begin().await.sqlite_context(failed())?;
        sqlx::query(AssertSqlSafe(formatdoc! {"
            INSERT INTO {families}
              (uid, subject, generation, rotated_at, idle_expires_at, expires_at)
            VALUES (?1, ?2, 0, ?3, ?4, ?5)
        "}))
        .bind(Uuid::from(family.uid))
        .bind(family.subject.as_str())
        .bind(family.created_at.as_microsecond())
        .bind(family.idle_expires_at.as_microsecond())
        .bind(family.expires_at.map(|at| at.as_microsecond()))
        .execute(&mut *tx)
        .await
        .sqlite_context(failed())?;
        sqlx::query(AssertSqlSafe(format!(
            "INSERT INTO {tokens} (hash, family_uid, generation) VALUES (?1, ?2, 0)"
        )))
        .bind(token.as_bytes().as_slice())
        .bind(Uuid::from(family.uid))
        .execute(&mut *tx)
        .await
        .sqlite_context(failed())?;
        tx.commit().await.sqlite_context(failed())?;
        Ok(())
    }

    /// The family of `token` and the generation it was issued at.
    pub async fn find(
        conn: &mut SqliteConnection,
        tables: &Tables,
        token: &TokenHash,
    ) -> PortResult<Option<Found>> {
        let Tables { families, tokens } = tables;
        let row: Option<FoundRow> = sqlx::query_as(AssertSqlSafe(formatdoc! {"
            SELECT
              family.uid,
              family.subject,
              family.generation,
              family.rotated_at,
              family.idle_expires_at,
              family.expires_at,
              token.generation AS token_generation
            FROM {tokens} AS token
            JOIN {families} AS family ON family.uid = token.family_uid
            WHERE token.hash = ?1
        "}))
        .bind(token.as_bytes().as_slice())
        .fetch_optional(conn)
        .await
        .sqlite_context("failed to find a refresh token")?;

        row.map(FoundRow::found).transpose()
    }

    /// What [`find`] reads, each time in microseconds since the Unix epoch.
    #[derive(sqlx::FromRow)]
    struct FoundRow {
        uid: Uuid,
        subject: String,
        generation: i64,
        rotated_at: i64,
        idle_expires_at: i64,
        expires_at: Option<i64>,
        token_generation: i64,
    }

    impl FoundRow {
        fn found(self) -> PortResult<Found> {
            let family = Family {
                uid: self.uid.into(),
                subject: Subject::new(self.subject).map_err(kept_wrong)?,
                generation: generation_of(self.generation)?,
                rotated_at: timestamp(self.rotated_at)?,
                idle_expires_at: timestamp(self.idle_expires_at)?,
                expires_at: self.expires_at.map(timestamp).transpose()?,
            };
            Ok(Found {
                family,
                generation: generation_of(self.token_generation)?,
            })
        }
    }

    /// Moves the family on from `rotation.from`, with its new token.
    pub async fn rotate(
        conn: &mut SqliteConnection,
        tables: &Tables,
        rotation: &Rotation,
    ) -> PortResult<Written> {
        let Tables { families, tokens } = tables;
        let failed = || format!("failed to rotate the sign-in {}", rotation.family);
        let mut tx = conn.begin().await.sqlite_context(failed())?;
        let moved: Option<i64> = sqlx::query_scalar(AssertSqlSafe(formatdoc! {"
            UPDATE {families}
            SET generation = generation + 1, rotated_at = ?2, idle_expires_at = ?3
            WHERE uid = ?1 AND generation = ?4
            RETURNING generation
        "}))
        .bind(Uuid::from(rotation.family))
        .bind(rotation.at.as_microsecond())
        .bind(rotation.idle_expires_at.as_microsecond())
        .bind(i64::from(rotation.from))
        .fetch_optional(&mut *tx)
        .await
        .sqlite_context(failed())?;
        let Some(generation) = moved else {
            return Ok(Written::Stale);
        };
        sqlx::query(AssertSqlSafe(format!(
            "INSERT INTO {tokens} (hash, family_uid, generation) VALUES (?1, ?2, ?3)"
        )))
        .bind(rotation.token.as_bytes().as_slice())
        .bind(Uuid::from(rotation.family))
        .bind(generation)
        .execute(&mut *tx)
        .await
        .sqlite_context(failed())?;
        tx.commit().await.sqlite_context(failed())?;
        Ok(Written::Done)
    }

    /// Adds `token` to the family at `generation`. Writes take turns, so no rotation
    /// moves the family between the check and the insert.
    pub async fn add(
        conn: &mut SqliteConnection,
        tables: &Tables,
        family: FamilyUid,
        generation: u32,
        token: &TokenHash,
    ) -> PortResult<Written> {
        let Tables { families, tokens } = tables;
        let written = sqlx::query(AssertSqlSafe(formatdoc! {"
            INSERT INTO {tokens} (hash, family_uid, generation)
            SELECT ?3, uid, generation FROM {families}
            WHERE uid = ?1 AND generation = ?2
        "}))
        .bind(Uuid::from(family))
        .bind(i64::from(generation))
        .bind(token.as_bytes().as_slice())
        .execute(conn)
        .await
        .sqlite_context(format!("failed to add a token to the sign-in {family}"))?;
        Ok(written_by(written.rows_affected()))
    }

    /// Deletes `family` with its tokens.
    pub async fn revoke(
        conn: &mut SqliteConnection,
        tables: &Tables,
        family: FamilyUid,
    ) -> PortResult<()> {
        let Tables { families, .. } = tables;
        sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM {families} WHERE uid = ?1"
        )))
        .bind(Uuid::from(family))
        .execute(conn)
        .await
        .sqlite_context(format!("failed to revoke the sign-in {family}"))?;
        Ok(())
    }

    /// Deletes each family of `subject` with its tokens, giving how many.
    pub async fn revoke_subject(
        conn: &mut SqliteConnection,
        tables: &Tables,
        subject: &Subject,
    ) -> PortResult<u64> {
        let Tables { families, .. } = tables;
        let deleted = sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM {families} WHERE subject = ?1"
        )))
        .bind(subject.as_str())
        .execute(conn)
        .await
        .sqlite_context("failed to revoke a subject's sign-ins")?;
        Ok(deleted.rows_affected())
    }

    /// Deletes up to `limit` of the families that ended at or before `now`, with their
    /// tokens, those that ended first first, giving how many.
    pub async fn purge(
        conn: &mut SqliteConnection,
        tables: &Tables,
        now: Timestamp,
        limit: u64,
    ) -> PortResult<u64> {
        let deleted = sqlx::query(AssertSqlSafe(purge_statement(tables)))
            .bind(now.as_microsecond())
            .bind(i64::try_from(limit).expect("a purge's batch fits in i64"))
            .execute(conn)
            .await
            .sqlite_context("failed to purge the sign-ins that ended")?;
        Ok(deleted.rows_affected())
    }

    /// The statement [`purge`] runs, which must find the families by the index on when
    /// each ends, so [`ENDS_AT`] is written as the index has it.
    pub(crate) fn purge_statement(tables: &Tables) -> String {
        let Tables { families, .. } = tables;
        formatdoc! {"
            DELETE FROM {families}
            WHERE uid IN (
              SELECT uid FROM {families}
              WHERE {ENDS_AT} <= ?1
              ORDER BY {ENDS_AT}
              LIMIT ?2
            )
        "}
    }

    /// The failure of a row that doesn't hold what the store writes.
    fn kept_wrong(error: impl Into<anyhow::Error>) -> Failure {
        Failure::new(
            FailureKind::Other,
            error
                .into()
                .context("a sign-in's row holds what the store doesn't write"),
        )
    }

    /// A generation as the store keeps it.
    fn generation_of(kept: i64) -> Result<u32, Failure> {
        u32::try_from(kept).map_err(kept_wrong)
    }

    /// The time `micros` microseconds after the Unix epoch.
    fn timestamp(micros: i64) -> Result<Timestamp, Failure> {
        Timestamp::from_microsecond(micros).map_err(kept_wrong)
    }

    /// Whether a write of `rows` rows wrote; a stale one writes none.
    fn written_by(rows: u64) -> Written {
        if rows == 0 {
            Written::Stale
        } else {
            Written::Done
        }
    }
}
