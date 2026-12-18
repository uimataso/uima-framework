//! [`SqliteRefreshTokenStore`], a [`RefreshTokenStore`] that keeps sign-ins in
//! SQLite tables.
//!
//! # Examples
//!
//! The app keeps [`SqliteRefreshTokens`] and its [`RefreshPolicy`] beside its
//! client, and lends an issuer on the client's connection, so with
//! `Db<InTransaction>` as its transaction a new user's first sign-in or a password
//! change commits with the rest of it. It serves [`RefreshTokenRotator`] from a
//! [`SqliteRefreshTokenStore`] on its pool only, as its doc says.
//!
//! [`RefreshPolicy`]: uima_auth::refresh::RefreshPolicy
//! [`RefreshTokenRotator`]: uima_auth::refresh::RefreshTokenRotator
//!
//! ```no_run
//! use uima_auth::refresh::{
//!     PurgeJob, RefreshIdleTtl, RefreshPolicy, RefreshTokenIssuerOn, RefreshTokenManager,
//! };
//! use uima_auth_sqlite_sqlx::{SqliteRefreshTokenStore, SqliteRefreshTokens, migrator};
//! use uima_client_sqlite_sqlx::{Pool, Source, Sqlite, TablePrefix};
//!
//! const POLICY: RefreshPolicy = RefreshPolicy::new(RefreshIdleTtl::from_secs(30 * 24 * 60 * 60));
//!
//! struct Db<S = Pool> {
//!     sqlite: Sqlite<S>,
//!     sign_ins: SqliteRefreshTokens,
//! }
//!
//! impl<S: Source> RefreshTokenIssuerOn for Db<S> {
//!     type Issuer<'a>
//!         = RefreshTokenManager<SqliteRefreshTokenStore<&'a Sqlite<S>>>
//!     where
//!         Self: 'a;
//!
//!     fn issuer_on(&self) -> Self::Issuer<'_> {
//!         RefreshTokenManager::new(self.sign_ins.on(&self.sqlite), POLICY)
//!     }
//! }
//!
//! async fn db(
//!     sqlite: Sqlite,
//! ) -> anyhow::Result<(Db, RefreshTokenManager<SqliteRefreshTokenStore>)> {
//!     let prefix = TablePrefix::new("auth_users")?;
//!     sqlite.migrate_in(&prefix, migrator()).await?;
//!     let sign_ins = SqliteRefreshTokens::new(&prefix);
//!     let rotator = RefreshTokenManager::new(sign_ins.store(sqlite.clone()), POLICY);
//!
//!     // Run by a `uima_worker::periodic::Runner`.
//!     let purge = PurgeJob::new("purge-user-sign-ins", sign_ins.store(sqlite.clone()));
//!     Ok((Db { sqlite, sign_ins }, rotator))
//! }
//! ```

use std::sync::{Arc, LazyLock};

use sqlx::SqliteConnection;
use sqlx::migrate::Migrator;
use uima_auth::refresh::{
    Family, FamilyUid, Found, NewFamily, RefreshTokenStore, Rotation, Subject, TokenHash, Written,
};
use uima_client_sqlite_sqlx::{Source, Sqlite, SqliteContext as _, TablePrefix};
use uima_core::{Failure, FailureKind, PortResult, Uuid};
use uima_time::jiff::Timestamp;

#[cfg(test)]
mod tests;

/// How many sign-ins a purge deletes at most.
///
/// The batch is small, since a sign-in has any number of tokens, and every other
/// write waits for the statement.
const PURGE_BATCH: u64 = 10;

/// The migrations that make the `uima_refresh_families` and `uima_refresh_tokens`
/// tables, to run with [`Sqlite::migrate_in`].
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

/// The `uima_refresh_families` and `uima_refresh_tokens` tables with a prefix,
/// which [`migrator`] makes, holding no connection.
///
/// An app keeps it beside its client and lends a [`SqliteRefreshTokenStore`] with
/// [`on`](Self::on), so its transaction lends one on its own connection.
#[derive(Debug, Clone)]
pub struct SqliteRefreshTokens {
    tables: Arc<Tables>,
}

impl SqliteRefreshTokens {
    /// The tables with `prefix`, where [`migrator`] must have run.
    pub fn new(prefix: &TablePrefix) -> Self {
        Self {
            tables: Arc::new(Tables {
                families: prefix.table("uima_refresh_families"),
                tokens: prefix.table("uima_refresh_tokens"),
            }),
        }
    }

    /// A store on `sqlite`'s connection, writing in its transaction when it is one.
    ///
    /// A transaction holds the database's write lock until it ends, so a refresh on the
    /// pool waits until then, and fails once that is longer than `busy_timeout`; write
    /// sign-ins last before committing.
    pub fn on<'a, S: Source>(
        &self,
        sqlite: &'a Sqlite<S>,
    ) -> SqliteRefreshTokenStore<&'a Sqlite<S>> {
        SqliteRefreshTokenStore {
            sqlite,
            tokens: self.clone(),
        }
    }

    /// A store on `sqlite`'s pool, which it holds.
    ///
    /// It is for the [`RefreshTokenRotator`], a [`PurgeJob`] and tests. A use case's
    /// context lends a store with [`on`](Self::on) instead, so its transaction lends
    /// one on its own connection.
    ///
    /// [`RefreshTokenRotator`]: uima_auth::refresh::RefreshTokenRotator
    /// [`PurgeJob`]: uima_auth::refresh::PurgeJob
    pub fn store(&self, sqlite: Sqlite) -> SqliteRefreshTokenStore {
        SqliteRefreshTokenStore {
            sqlite,
            tokens: self.clone(),
        }
    }
}

/// A [`RefreshTokenStore`] on [`SqliteRefreshTokens`], writing on `P`, a pool it
/// holds from [`store`](SqliteRefreshTokens::store), or a [`Sqlite`] it borrows
/// from [`on`](SqliteRefreshTokens::on).
#[derive(Debug, Clone)]
pub struct SqliteRefreshTokenStore<P = Sqlite> {
    sqlite: P,
    tokens: SqliteRefreshTokens,
}

impl SqliteRefreshTokenStore {
    /// The store on a borrow of the pool it holds.
    fn on_pool(&self) -> SqliteRefreshTokenStore<&Sqlite> {
        self.tokens.on(&self.sqlite)
    }
}

impl RefreshTokenStore for SqliteRefreshTokenStore {
    async fn create(&self, family: &NewFamily, token: &TokenHash) -> PortResult<()> {
        self.on_pool().create(family, token).await
    }

    async fn find(&self, token: &TokenHash) -> PortResult<Option<Found>> {
        self.on_pool().find(token).await
    }

    async fn rotate(&self, rotation: &Rotation) -> PortResult<Written> {
        self.on_pool().rotate(rotation).await
    }

    async fn add(
        &self,
        family: FamilyUid,
        generation: u32,
        token: &TokenHash,
    ) -> PortResult<Written> {
        self.on_pool().add(family, generation, token).await
    }

    async fn revoke(&self, family: FamilyUid) -> PortResult<()> {
        self.on_pool().revoke(family).await
    }

    async fn revoke_subject(&self, subject: &Subject) -> PortResult<u64> {
        self.on_pool().revoke_subject(subject).await
    }

    async fn purge(&self, now: Timestamp) -> PortResult<u64> {
        self.on_pool().purge(now).await
    }
}

impl<S: Source> RefreshTokenStore for SqliteRefreshTokenStore<&Sqlite<S>> {
    async fn create(&self, family: &NewFamily, token: &TokenHash) -> PortResult<()> {
        query::create(
            &mut self.sqlite.conn().await?,
            &self.tokens.tables,
            family,
            token,
        )
        .await
    }

    async fn find(&self, token: &TokenHash) -> PortResult<Option<Found>> {
        query::find(&mut *self.sqlite.conn().await?, &self.tokens.tables, token).await
    }

    async fn rotate(&self, rotation: &Rotation) -> PortResult<Written> {
        query::rotate(
            &mut self.sqlite.conn().await?,
            &self.tokens.tables,
            rotation,
        )
        .await
    }

    async fn add(
        &self,
        family: FamilyUid,
        generation: u32,
        token: &TokenHash,
    ) -> PortResult<Written> {
        query::add(
            &mut *self.sqlite.conn().await?,
            &self.tokens.tables,
            family,
            generation,
            token,
        )
        .await
    }

    async fn revoke(&self, family: FamilyUid) -> PortResult<()> {
        query::revoke(&mut *self.sqlite.conn().await?, &self.tokens.tables, family).await
    }

    async fn revoke_subject(&self, subject: &Subject) -> PortResult<u64> {
        query::revoke_subject(
            &mut *self.sqlite.conn().await?,
            &self.tokens.tables,
            subject,
        )
        .await
    }

    async fn purge(&self, now: Timestamp) -> PortResult<u64> {
        // Writes take turns, so every sign-in it finds ended is still there to delete.
        let mut conn = self.sqlite.conn().await?;
        query::purge(&mut conn, &self.tokens.tables, now, PURGE_BATCH).await
    }
}

/// The tables with their prefix, for a statement to name them by.
#[derive(Debug)]
struct Tables {
    families: String,
    tokens: String,
}

mod query {
    use indoc::formatdoc;
    use sqlx::AssertSqlSafe;
    use uima_client_sqlite_sqlx::Conn;

    use super::*;

    // The tables are each a checked prefix and a fixed name, never input.
    //
    // A write of two statements runs them in a transaction of its own, which is a savepoint on a
    // connection already in one, so a failed second statement leaves nothing of the first.

    /// When a family ends, the sooner of its idle and its max expiry, as the index has
    /// it.
    const ENDS_AT: &str = "min(idle_expires_at, ifnull(expires_at, idle_expires_at))";

    /// Keeps `family` at generation 0 with `token`.
    pub async fn create<S: Source>(
        conn: &mut Conn<'_, S>,
        tables: &Tables,
        family: &NewFamily,
        token: &TokenHash,
    ) -> PortResult<()> {
        let Tables { families, tokens } = tables;
        let failed = || format!("failed to create the sign-in {}", family.uid);
        let mut tx = conn
            .begin()
            .await
            .map_err(|failure| failure.context(failed()))?;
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
    pub async fn rotate<S: Source>(
        conn: &mut Conn<'_, S>,
        tables: &Tables,
        rotation: &Rotation,
    ) -> PortResult<Written> {
        let Tables { families, tokens } = tables;
        let failed = || format!("failed to rotate the sign-in {}", rotation.family);
        let mut tx = conn
            .begin()
            .await
            .map_err(|failure| failure.context(failed()))?;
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

    /// Adds `token` to the family at `generation`.
    ///
    /// Writes take turns, so no rotation moves the family between the check and the
    /// insert.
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

    /// Whether a write of `rows` rows wrote.
    ///
    /// A stale one writes none.
    fn written_by(rows: u64) -> Written {
        if rows == 0 {
            Written::Stale
        } else {
            Written::Done
        }
    }
}

/// Examples that don't compile, as an issuer can't be used once its transaction
/// ends:
///
/// ```compile_fail
/// # use uima_auth::refresh::{RefreshPolicy, RefreshTokenIssuer as _, RefreshTokenManager};
/// # use uima_auth_sqlite_sqlx::SqliteRefreshTokens;
/// # use uima_client_sqlite_sqlx::Sqlite;
/// # use uima_core::{HasTransaction as _, Transaction as _};
/// # use uima_time::jiff::Timestamp;
/// async fn sign_in(
///     sqlite: &Sqlite,
///     sign_ins: &SqliteRefreshTokens,
///     policy: RefreshPolicy,
///     now: Timestamp,
/// ) -> anyhow::Result<()> {
///     let tx = sqlite.begin().await?;
///     let issuer = RefreshTokenManager::new(sign_ins.on(&tx), policy);
///     tx.commit().await?;
///     issuer.issue(&"user-7".to_owned(), now).await?;
///     Ok(())
/// }
/// ```
///
/// A transaction lends no issuer on the pool:
///
/// ```compile_fail
/// # use uima_auth::refresh::{RefreshPolicy, RefreshTokenIssuerOn, RefreshTokenManager};
/// # use uima_auth_sqlite_sqlx::{SqliteRefreshTokenStore, SqliteRefreshTokens};
/// # use uima_client_sqlite_sqlx::{InTransaction, Sqlite};
/// struct Tx {
///     sqlite: Sqlite<InTransaction>,
///     pool: Sqlite,
///     sign_ins: SqliteRefreshTokens,
///     policy: RefreshPolicy,
/// }
///
/// impl RefreshTokenIssuerOn for Tx {
///     type Issuer<'a> = RefreshTokenManager<SqliteRefreshTokenStore<&'a Sqlite<InTransaction>>>;
///
///     fn issuer_on(&self) -> Self::Issuer<'_> {
///         RefreshTokenManager::new(self.sign_ins.on(&self.pool), self.policy)
///     }
/// }
/// ```
#[cfg(doctest)]
struct MisusesDontCompile;
