//! [`PostgresRefreshTokenStore`], a [`RefreshTokenStore`] that keeps sign-ins in
//! Postgres tables.
//!
//! # Examples
//!
//! The app keeps [`PostgresRefreshTokens`] and its [`RefreshPolicy`] beside its
//! client, and lends an issuer on the client's connection, so with
//! `Db<InTransaction>` as its transaction a new user's first sign-in or a password
//! change commits with the rest of it. It serves [`RefreshTokenRotator`] from a
//! [`PostgresRefreshTokenStore`] on its pool only, as its doc says.
//!
//! [`RefreshPolicy`]: uima_auth::refresh::RefreshPolicy
//! [`RefreshTokenRotator`]: uima_auth::refresh::RefreshTokenRotator
//!
//! ```no_run
//! use uima_auth::refresh::{
//!     PurgeJob, RefreshIdleTtl, RefreshPolicy, RefreshTokenIssuerOn, RefreshTokenManager,
//! };
//! use uima_auth_postgres_sqlx::{PostgresRefreshTokenStore, PostgresRefreshTokens, migrator};
//! use uima_client_postgres_sqlx::{Pool, Postgres, Schema, Source};
//!
//! const POLICY: RefreshPolicy = RefreshPolicy::new(RefreshIdleTtl::from_secs(30 * 24 * 60 * 60));
//!
//! struct Db<S = Pool> {
//!     postgres: Postgres<S>,
//!     sign_ins: PostgresRefreshTokens,
//! }
//!
//! impl<S: Source> RefreshTokenIssuerOn for Db<S> {
//!     type Issuer<'a>
//!         = RefreshTokenManager<PostgresRefreshTokenStore<&'a Postgres<S>>>
//!     where
//!         Self: 'a;
//!
//!     fn issuer_on(&self) -> Self::Issuer<'_> {
//!         RefreshTokenManager::new(self.sign_ins.on(&self.postgres), POLICY)
//!     }
//! }
//!
//! async fn db(
//!     postgres: Postgres,
//! ) -> anyhow::Result<(Db, RefreshTokenManager<PostgresRefreshTokenStore>)> {
//!     let schema = Schema::new("auth_users")?;
//!     postgres.migrate_in(&schema, migrator()).await?;
//!     let sign_ins = PostgresRefreshTokens::new(&schema);
//!     let rotator = RefreshTokenManager::new(sign_ins.store(postgres.clone()), POLICY);
//!
//!     // Run by a `uima_worker::periodic::Runner`.
//!     let purge = PurgeJob::new("purge-user-sign-ins", sign_ins.store(postgres.clone()));
//!     Ok((Db { postgres, sign_ins }, rotator))
//! }
//! ```

use std::sync::{Arc, LazyLock};

use sqlx::migrate::Migrator;
use uima_auth::refresh::{
    Family, FamilyUid, Found, NewFamily, RefreshTokenStore, Rotation, Subject, TokenHash, Written,
};
use uima_client_postgres_sqlx::{PgContext as _, Postgres, Schema, Source};
use uima_core::{Failure, FailureKind, PortResult, Uuid};
use uima_time::jiff::Timestamp;

/// How many sign-ins a purge deletes at most. Few, since a sign-in has any number
/// of tokens, and the statement holds the sign-ins' rows until their tokens are
/// deleted too.
const PURGE_BATCH: u64 = 10;

/// The migrations that make the `uima_refresh_families` and `uima_refresh_tokens`
/// tables, to run with [`Postgres::migrate_in`].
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

/// The `uima_refresh_families` and `uima_refresh_tokens` tables of a schema, which
/// [`migrator`] makes, holding no connection.
///
/// An app keeps it beside its client and lends a [`PostgresRefreshTokenStore`] with
/// [`on`](Self::on), so its transaction lends one on its own connection.
#[derive(Debug, Clone)]
pub struct PostgresRefreshTokens {
    tables: Arc<Tables>,
}

impl PostgresRefreshTokens {
    /// The tables in `schema`, where [`migrator`] must have run.
    pub fn new(schema: &Schema) -> Self {
        Self {
            tables: Arc::new(Tables {
                families: schema.table("uima_refresh_families"),
                tokens: schema.table("uima_refresh_tokens"),
            }),
        }
    }

    /// A store on `postgres`'s connection, writing in its transaction when it is one.
    ///
    /// A sign-in written in a transaction stays locked until it ends, so a refresh of
    /// it waits until then, and fails once that is longer than the pool's
    /// `lock_timeout`; write sign-ins last before committing.
    pub fn on<'a, S: Source>(
        &self,
        postgres: &'a Postgres<S>,
    ) -> PostgresRefreshTokenStore<&'a Postgres<S>> {
        PostgresRefreshTokenStore {
            postgres,
            tokens: self.clone(),
        }
    }

    /// A store on `postgres`'s pool, which it holds.
    ///
    /// It is for the [`RefreshTokenRotator`], a [`PurgeJob`] and tests. A use case's
    /// context lends a store with [`on`](Self::on) instead, so its transaction lends
    /// one on its own connection.
    ///
    /// [`RefreshTokenRotator`]: uima_auth::refresh::RefreshTokenRotator
    /// [`PurgeJob`]: uima_auth::refresh::PurgeJob
    pub fn store(&self, postgres: Postgres) -> PostgresRefreshTokenStore {
        PostgresRefreshTokenStore {
            postgres,
            tokens: self.clone(),
        }
    }
}

/// A [`RefreshTokenStore`] on [`PostgresRefreshTokens`], writing on `P`, a pool it
/// holds from [`store`](PostgresRefreshTokens::store), or a [`Postgres`] it borrows
/// from [`on`](PostgresRefreshTokens::on).
#[derive(Debug, Clone)]
pub struct PostgresRefreshTokenStore<P = Postgres> {
    postgres: P,
    tokens: PostgresRefreshTokens,
}

impl RefreshTokenStore for PostgresRefreshTokenStore {
    async fn create(&self, family: &NewFamily, token: &TokenHash) -> PortResult<()> {
        query::create(self.postgres.pool(), &self.tokens.tables, family, token).await
    }

    async fn find(&self, token: &TokenHash) -> PortResult<Option<Found>> {
        query::find(self.postgres.pool(), &self.tokens.tables, token).await
    }

    async fn rotate(&self, rotation: &Rotation) -> PortResult<Written> {
        query::rotate(self.postgres.pool(), &self.tokens.tables, rotation).await
    }

    async fn add(
        &self,
        family: FamilyUid,
        generation: u32,
        token: &TokenHash,
    ) -> PortResult<Written> {
        query::add(
            self.postgres.pool(),
            &self.tokens.tables,
            family,
            generation,
            token,
        )
        .await
    }

    async fn revoke(&self, family: FamilyUid) -> PortResult<()> {
        query::revoke(self.postgres.pool(), &self.tokens.tables, family).await
    }

    async fn revoke_subject(&self, subject: &Subject) -> PortResult<u64> {
        query::revoke_subject(self.postgres.pool(), &self.tokens.tables, subject).await
    }

    async fn purge(&self, now: Timestamp) -> PortResult<u64> {
        loop {
            let batch =
                query::purge(self.postgres.pool(), &self.tokens.tables, now, PURGE_BATCH).await?;
            // Goes on when other writes took the whole batch first, as more may be left.
            if batch.deleted > 0 || batch.found == 0 {
                return Ok(batch.deleted);
            }
        }
    }
}

impl<S: Source> RefreshTokenStore for PostgresRefreshTokenStore<&Postgres<S>> {
    async fn create(&self, family: &NewFamily, token: &TokenHash) -> PortResult<()> {
        query::create(
            &mut *self.postgres.conn().await?,
            &self.tokens.tables,
            family,
            token,
        )
        .await
    }

    async fn find(&self, token: &TokenHash) -> PortResult<Option<Found>> {
        query::find(
            &mut *self.postgres.conn().await?,
            &self.tokens.tables,
            token,
        )
        .await
    }

    async fn rotate(&self, rotation: &Rotation) -> PortResult<Written> {
        query::rotate(
            &mut *self.postgres.conn().await?,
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
            &mut *self.postgres.conn().await?,
            &self.tokens.tables,
            family,
            generation,
            token,
        )
        .await
    }

    async fn revoke(&self, family: FamilyUid) -> PortResult<()> {
        query::revoke(
            &mut *self.postgres.conn().await?,
            &self.tokens.tables,
            family,
        )
        .await
    }

    async fn revoke_subject(&self, subject: &Subject) -> PortResult<u64> {
        query::revoke_subject(
            &mut *self.postgres.conn().await?,
            &self.tokens.tables,
            subject,
        )
        .await
    }

    async fn purge(&self, now: Timestamp) -> PortResult<u64> {
        loop {
            let mut conn = self.postgres.conn().await?;
            let batch = query::purge(&mut *conn, &self.tokens.tables, now, PURGE_BATCH).await?;
            // Goes on when other writes took the whole batch first, as more may be left.
            if batch.deleted > 0 || batch.found == 0 {
                return Ok(batch.deleted);
            }
        }
    }
}

/// The tables in their schema, for a statement to name them by.
#[derive(Debug)]
struct Tables {
    families: String,
    tokens: String,
}

mod query {
    use indoc::formatdoc;
    use sqlx::postgres::types::PgInterval;
    use sqlx::{AssertSqlSafe, PgExecutor};

    use super::*;

    // The tables are each a quoted schema and a fixed name, never input.

    /// Keeps `family` at generation 0 with `token`.
    pub async fn create<'c>(
        e: impl PgExecutor<'c>,
        tables: &Tables,
        family: &NewFamily,
        token: &TokenHash,
    ) -> PortResult<()> {
        let Tables { families, tokens } = tables;
        sqlx::query(AssertSqlSafe(formatdoc! {"
            WITH family AS (
              INSERT INTO {families}
                (uid, subject, generation, rotated_at, idle_expires_at, expires_at)
              VALUES (
                $1, $2, 0,
                timestamptz 'epoch' + $3,
                timestamptz 'epoch' + $4,
                timestamptz 'epoch' + $5
              )
              RETURNING uid
            )
            INSERT INTO {tokens} (hash, family_uid, generation)
            SELECT $6, uid, 0 FROM family
        "}))
        .bind(Uuid::from(family.uid))
        .bind(family.subject.as_str())
        .bind(since_epoch(family.created_at))
        .bind(since_epoch(family.idle_expires_at))
        .bind(family.expires_at.map(since_epoch))
        .bind(token.as_bytes().as_slice())
        .execute(e)
        .await
        .pg_context(format!("failed to create the sign-in {}", family.uid))?;
        Ok(())
    }

    /// The family of `token` and the generation it was issued at.
    pub async fn find<'c>(
        e: impl PgExecutor<'c>,
        tables: &Tables,
        token: &TokenHash,
    ) -> PortResult<Option<Found>> {
        let Tables { families, tokens } = tables;
        let row: Option<FoundRow> = sqlx::query_as(AssertSqlSafe(formatdoc! {"
            SELECT
              family.uid,
              family.subject,
              family.generation,
              (extract(epoch FROM family.rotated_at) * 1000000)::int8 AS rotated_at,
              (extract(epoch FROM family.idle_expires_at) * 1000000)::int8 AS idle_expires_at,
              (extract(epoch FROM family.expires_at) * 1000000)::int8 AS expires_at,
              token.generation AS token_generation
            FROM {tokens} AS token
            JOIN {families} AS family ON family.uid = token.family_uid
            WHERE token.hash = $1
        "}))
        .bind(token.as_bytes().as_slice())
        .fetch_optional(e)
        .await
        .pg_context("failed to find a refresh token")?;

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
    pub async fn rotate<'c>(
        e: impl PgExecutor<'c>,
        tables: &Tables,
        rotation: &Rotation,
    ) -> PortResult<Written> {
        let Tables { families, tokens } = tables;
        let written = sqlx::query(AssertSqlSafe(formatdoc! {"
            WITH moved AS (
              UPDATE {families}
              SET generation = generation + 1,
                rotated_at = timestamptz 'epoch' + $2,
                idle_expires_at = timestamptz 'epoch' + $3
              WHERE uid = $1 AND generation = $4
              RETURNING uid, generation
            )
            INSERT INTO {tokens} (hash, family_uid, generation)
            SELECT $5, uid, generation FROM moved
        "}))
        .bind(Uuid::from(rotation.family))
        .bind(since_epoch(rotation.at))
        .bind(since_epoch(rotation.idle_expires_at))
        .bind(i64::from(rotation.from))
        .bind(rotation.token.as_bytes().as_slice())
        .execute(e)
        .await
        .pg_context(format!("failed to rotate the sign-in {}", rotation.family))?;
        Ok(written_by(written.rows_affected()))
    }

    /// Adds `token` to the family at `generation`, holding the family's row so that a
    /// rotation waits for it.
    pub async fn add<'c>(
        e: impl PgExecutor<'c>,
        tables: &Tables,
        family: FamilyUid,
        generation: u32,
        token: &TokenHash,
    ) -> PortResult<Written> {
        let Tables { families, tokens } = tables;
        let written = sqlx::query(AssertSqlSafe(formatdoc! {"
            WITH family AS (
              SELECT uid, generation FROM {families}
              WHERE uid = $1 AND generation = $2
              FOR SHARE
            )
            INSERT INTO {tokens} (hash, family_uid, generation)
            SELECT $3, uid, generation FROM family
        "}))
        .bind(Uuid::from(family))
        .bind(i64::from(generation))
        .bind(token.as_bytes().as_slice())
        .execute(e)
        .await
        .pg_context(format!("failed to add a token to the sign-in {family}"))?;
        Ok(written_by(written.rows_affected()))
    }

    /// Deletes `family` with its tokens.
    pub async fn revoke<'c>(
        e: impl PgExecutor<'c>,
        tables: &Tables,
        family: FamilyUid,
    ) -> PortResult<()> {
        let Tables { families, .. } = tables;
        sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM {families} WHERE uid = $1"
        )))
        .bind(Uuid::from(family))
        .execute(e)
        .await
        .pg_context(format!("failed to revoke the sign-in {family}"))?;
        Ok(())
    }

    /// Deletes each family of `subject` with its tokens, giving how many.
    ///
    /// Locks them in the order of their uids, as [`purge`] does, so the two don't
    /// deadlock on the families both delete.
    pub async fn revoke_subject<'c>(
        e: impl PgExecutor<'c>,
        tables: &Tables,
        subject: &Subject,
    ) -> PortResult<u64> {
        let Tables { families, .. } = tables;
        let deleted = sqlx::query(AssertSqlSafe(formatdoc! {"
            DELETE FROM {families}
            WHERE uid IN (
              SELECT uid FROM {families}
              WHERE subject = $1
              ORDER BY uid
              FOR UPDATE
            )
        "}))
        .bind(subject.as_str())
        .execute(e)
        .await
        .pg_context("failed to revoke a subject's sign-ins")?;
        Ok(deleted.rows_affected())
    }

    /// What [`purge`] did.
    pub struct Purged {
        /// How many families it found ended.
        pub found: u64,
        /// How many of them it deleted; another write may have deleted or rotated the rest
        /// since.
        pub deleted: u64,
    }

    /// Deletes up to `limit` of the families that ended at or before `now`, with their
    /// tokens.
    ///
    /// Finds them by when they end, as the index has them, and locks them in the order
    /// of their uids, as [`revoke_subject`] does. Checks again when each ended, as a
    /// rotation may have moved it on since it was found.
    pub async fn purge<'c>(
        e: impl PgExecutor<'c>,
        tables: &Tables,
        now: Timestamp,
        limit: u64,
    ) -> PortResult<Purged> {
        let Tables { families, .. } = tables;
        let (found, deleted): (i64, i64) = sqlx::query_as(AssertSqlSafe(formatdoc! {"
            WITH found AS (
              SELECT uid FROM {families}
              WHERE LEAST(idle_expires_at, expires_at) <= timestamptz 'epoch' + $1
              ORDER BY LEAST(idle_expires_at, expires_at)
              LIMIT $2
            ),
            deleted AS (
              DELETE FROM {families}
              WHERE uid IN (
                SELECT uid FROM {families}
                WHERE uid IN (SELECT uid FROM found)
                  AND LEAST(idle_expires_at, expires_at) <= timestamptz 'epoch' + $1
                ORDER BY uid
                FOR UPDATE
              )
              RETURNING uid
            )
            SELECT (SELECT count(*) FROM found), (SELECT count(*) FROM deleted)
        "}))
        .bind(since_epoch(now))
        .bind(i64::try_from(limit).expect("a purge's batch fits in i64"))
        .fetch_one(e)
        .await
        .pg_context("failed to purge the sign-ins that ended")?;
        Ok(Purged {
            found: found.unsigned_abs(),
            deleted: deleted.unsigned_abs(),
        })
    }

    /// The time from the Unix epoch to `at`, in the whole microseconds a `timestamptz`
    /// keeps.
    ///
    /// An interval, since Postgres multiplies one by a number only as a float, which
    /// counts microseconds one by one only up to 2^53, in the year 2255.
    fn since_epoch(at: Timestamp) -> PgInterval {
        PgInterval {
            months: 0,
            days: 0,
            microseconds: at.as_microsecond(),
        }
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

/// An issuer can't be used once its transaction ends:
///
/// ```compile_fail
/// # use uima_auth::refresh::{RefreshPolicy, RefreshTokenIssuer as _, RefreshTokenManager};
/// # use uima_auth_postgres_sqlx::PostgresRefreshTokens;
/// # use uima_client_postgres_sqlx::Postgres;
/// # use uima_core::{HasTransaction as _, Transaction as _};
/// # use uima_time::jiff::Timestamp;
/// async fn sign_in(
///     postgres: &Postgres,
///     sign_ins: &PostgresRefreshTokens,
///     policy: RefreshPolicy,
///     now: Timestamp,
/// ) -> anyhow::Result<()> {
///     let tx = postgres.begin().await?;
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
/// # use uima_auth_postgres_sqlx::{PostgresRefreshTokenStore, PostgresRefreshTokens};
/// # use uima_client_postgres_sqlx::{InTransaction, Postgres};
/// struct Tx {
///     postgres: Postgres<InTransaction>,
///     pool: Postgres,
///     sign_ins: PostgresRefreshTokens,
///     policy: RefreshPolicy,
/// }
///
/// impl RefreshTokenIssuerOn for Tx {
///     type Issuer<'a> = RefreshTokenManager<PostgresRefreshTokenStore<&'a Postgres<InTransaction>>>;
///
///     fn issuer_on(&self) -> Self::Issuer<'_> {
///         RefreshTokenManager::new(self.sign_ins.on(&self.pool), self.policy)
///     }
/// }
/// ```
#[cfg(doctest)]
struct MisusesDontCompile;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use uima_auth::refresh::{
        RefreshError, RefreshIdleTtl, RefreshMaxTtl, RefreshPolicy, RefreshToken,
        RefreshTokenIssuer as _, RefreshTokenManager, RefreshTokenRotator as _, contract,
    };
    use uima_client_postgres_sqlx::InTransaction;
    use uima_client_postgres_sqlx::testing::TestPostgres;
    use uima_core::{HasTransaction as _, Transaction as _};
    use uima_migrations_lock::check_migrations_lock;
    use uima_testing::{assert, check};

    use super::*;

    #[tokio::test]
    async fn migrations_are_locked() {
        check_migrations_lock(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations")).await;
    }

    #[tokio::test]
    async fn it_passes_the_contract() {
        let postgres = TestPostgres::start(&app()).await;
        contract::run_all(async || isolated(&postgres).await.1).await;
        contract::concurrency::run_all(async || isolated(&postgres).await.1).await;

        // The store's own cases, on the server the contract ran on.

        // The purge would lock the families by when they end, and the revoke by where they lie.
        revoke_subject_and_purge_at_once_on_a_big_table_both_delete(&postgres, [1, 3, 2, 4]).await;
        // When they end is the order of their uids, so only the revoke would lock in another.
        revoke_subject_and_purge_at_once_on_a_big_table_both_delete(&postgres, [3, 5, 1, 2]).await;
        an_add_waits_for_a_rotation_of_its_family_and_is_stale(&postgres).await;
        a_purge_waits_for_a_rotation_of_an_ended_family_and_keeps_it(&postgres).await;
        a_row_the_store_didn_t_write_fails_as_other(&postgres).await;
        create_with_a_token_kept_already_keeps_no_family(&postgres).await;
        purge_deletes_in_batches_every_sign_in_that_ended(&postgres).await;
        a_purge_goes_on_when_another_write_deletes_its_batch_first(&postgres).await;
        stores_in_two_schemas_keep_their_sign_ins_apart(&postgres).await;
        a_sign_in_issued_on_a_transaction_is_kept_once_it_commits(&postgres).await;
        revoke_subject_on_a_transaction_signs_out_once_it_commits(&postgres).await;
        refreshes_of_one_token_on_two_transactions_at_once_each_get_a_token(&postgres).await;
        a_reuse_found_on_a_transaction_rolls_back_with_it(&postgres).await;
        a_refresh_waits_for_a_transaction_that_revoked_its_sign_in(&postgres).await;
    }

    #[tokio::test]
    async fn it_passes_the_contract_on_a_transaction() {
        let postgres = TestPostgres::start(&app()).await;
        // Not `concurrency`, as its one connection takes one call at a time.
        contract::run_all(async || {
            let (postgres, store) = isolated(&postgres).await;
            // Never committed; each case sees its own writes on it.
            let tx: &'static Postgres<InTransaction> =
                Box::leak(Box::new(postgres.begin().await.unwrap()));
            store.tokens.on(tx)
        })
        .await;
    }

    const IDLE: RefreshIdleTtl = RefreshIdleTtl::from_secs(60 * 60);
    const MAX: RefreshMaxTtl = RefreshMaxTtl::from_secs(24 * 60 * 60);
    const USER: &str = "user-7";

    /// An issuer on `store`.
    fn issuer<S: RefreshTokenStore>(store: S) -> RefreshTokenManager<S> {
        RefreshTokenManager::new(store, RefreshPolicy::new(IDLE).with_max(MAX))
    }

    async fn a_sign_in_issued_on_a_transaction_is_kept_once_it_commits(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;
        let now = Timestamp::from_second(1_798_761_600).unwrap();

        for commits in [false, true] {
            let tx = postgres.begin().await.unwrap();
            let issued = issuer(store.tokens.on(&tx))
                .issue(&USER.to_owned(), now)
                .await
                .unwrap();
            check!(let Ok(Some(_)) = store.tokens.on(&tx).find(&TokenHash::of(&issued.token)).await);
            check!(store.find(&TokenHash::of(&issued.token)).await.unwrap() == None);
            if commits {
                tx.commit().await.unwrap();
            } else {
                tx.rollback().await.unwrap();
            }

            let kept = store.find(&TokenHash::of(&issued.token)).await.unwrap();
            check!(kept.is_some() == commits, "{commits}");
        }
    }

    async fn revoke_subject_on_a_transaction_signs_out_once_it_commits(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;
        let now = Timestamp::from_second(1_798_761_600).unwrap();
        let issued = issuer(store.clone())
            .issue(&USER.to_owned(), now)
            .await
            .unwrap();

        for commits in [false, true] {
            let tx = postgres.begin().await.unwrap();
            check!(
                issuer(store.tokens.on(&tx))
                    .revoke_subject(&USER)
                    .await
                    .unwrap()
                    == 1
            );
            check!(let Ok(Some(_)) = store.find(&TokenHash::of(&issued.token)).await);
            if commits {
                tx.commit().await.unwrap();
            } else {
                tx.rollback().await.unwrap();
            }

            let kept = store.find(&TokenHash::of(&issued.token)).await.unwrap();
            check!(kept.is_some() != commits, "{commits}");
        }
    }

    /// Two refreshes of one token, each on a transaction, as a client sends them at
    /// once. The second waits for the first to commit, then takes the token within the
    /// grace.
    async fn refreshes_of_one_token_on_two_transactions_at_once_each_get_a_token(
        postgres: &TestPostgres,
    ) {
        let (postgres, store) = isolated(postgres).await;
        let now = Timestamp::from_second(1_798_761_600).unwrap();
        let issued = issuer(store.clone())
            .issue(&USER.to_owned(), now)
            .await
            .unwrap();
        let first = postgres.begin().await.unwrap();
        let rotated = issuer(store.tokens.on(&first))
            .refresh::<String>(&issued.token, now + Duration::from_secs(1))
            .await
            .unwrap();

        let second = tokio::spawn({
            let (postgres, store) = (postgres.clone(), store.clone());
            let token = RefreshToken::new(issued.token.expose()).unwrap();
            async move {
                let tx = postgres.begin().await.unwrap();
                let refreshed = issuer(store.tokens.on(&tx))
                    .refresh::<String>(&token, now + Duration::from_secs(2))
                    .await;
                tx.commit().await.unwrap();
                refreshed
            }
        });
        waiting(&postgres, 1).await;
        first.commit().await.unwrap();

        assert!(let Ok(again) = second.await.unwrap());
        check!(again.token != rotated.token);
        check!(again.family == rotated.family);
        for token in [&rotated.token, &again.token] {
            let found = store.find(&TokenHash::of(token)).await.unwrap();
            check!(found.map(|found| found.generation) == Some(1));
        }
    }

    /// Why a refresh goes on the pool: the revoke of a reuse found on a transaction
    /// that is then dropped rolls back, keeping the thief's sign-in.
    async fn a_reuse_found_on_a_transaction_rolls_back_with_it(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;
        let now = Timestamp::from_second(1_798_761_600).unwrap();
        let pool = issuer(store.clone());
        let stolen = pool.issue(&USER.to_owned(), now).await.unwrap();
        let thief = pool
            .refresh::<String>(&stolen.token, now + Duration::from_secs(1))
            .await
            .unwrap();

        let tx = postgres.begin().await.unwrap();
        let reused = issuer(store.tokens.on(&tx))
            .refresh::<String>(&stolen.token, now + Duration::from_secs(60))
            .await;
        assert!(let Err(RefreshError::Reused) = reused);
        drop(tx);

        check!(
            pool.refresh::<String>(&thief.token, now + Duration::from_secs(61))
                .await
                .is_ok()
        );
    }

    /// A refresh of a sign-in a transaction revoked waits for it, and finds it gone
    /// once it commits.
    async fn a_refresh_waits_for_a_transaction_that_revoked_its_sign_in(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;
        let now = Timestamp::from_second(1_798_761_600).unwrap();
        let issued = issuer(store.clone())
            .issue(&USER.to_owned(), now)
            .await
            .unwrap();
        let tx = postgres.begin().await.unwrap();
        issuer(store.tokens.on(&tx))
            .revoke_subject(&USER)
            .await
            .unwrap();

        let refresh = tokio::spawn({
            let store = store.clone();
            async move {
                issuer(store)
                    .refresh::<String>(&issued.token, now + Duration::from_secs(1))
                    .await
            }
        });
        waiting(&postgres, 1).await;
        tx.commit().await.unwrap();

        assert!(let Err(RefreshError::Invalid) = refresh.await.unwrap());
    }

    /// An app's migrations.
    fn app() -> Migrator {
        sqlx::migrate!("./testdata/app-migrations")
    }

    /// A store in the schema `auth` of a database of its own.
    async fn isolated(postgres: &TestPostgres) -> (Postgres, PostgresRefreshTokenStore) {
        let postgres = postgres.isolated().await;
        let schema = Schema::new("auth").unwrap();
        // Beside another migrator's, as two crates share a schema.
        postgres.migrate_in(&schema, &app()).await.unwrap();
        postgres.migrate_in(&schema, migrator()).await.unwrap();
        let store = PostgresRefreshTokens::new(&schema).store(postgres.clone());
        (postgres, store)
    }

    /// On a table big enough that a purge goes by when each sign-in ends, while a
    /// subject's revoke goes by where its rows lie, the two meet on families of the
    /// subject, which each would lock in another order.
    async fn revoke_subject_and_purge_at_once_on_a_big_table_both_delete(
        postgres: &TestPostgres,
        uids: [u128; 4],
    ) {
        let (postgres, store) = isolated(postgres).await;
        let now = Timestamp::from_second(1_798_761_600).unwrap();
        let ago = |hours: u64| now - Duration::from_secs(hours * 60 * 60);
        let later = now + Duration::from_secs(60 * 60);
        // Kept in this order. The purge finds them by when they end, so oldest, held, then old.
        let [old, live, oldest, held] = uids.map(|uid| FamilyUid::from(Uuid::from_u128(uid)));
        for (uid, subject, idle_expires_at) in [
            (old, "user-7", ago(1)),
            (live, "user-7", later),
            (oldest, "user-7", ago(3)),
            (held, "user-8", ago(2)),
        ] {
            let family = NewFamily {
                uid,
                subject: Subject::new(subject).unwrap(),
                created_at: ago(10),
                idle_expires_at,
                expires_at: Some(later),
            };
            store.create(&family, &token(uid)).await.unwrap();
        }
        sqlx::raw_sql(indoc::indoc! {"
            INSERT INTO auth.uima_refresh_families
            SELECT gen_random_uuid(), 'user-' || i % 2000, 0, '2100-01-01', '2100-01-01',
              '2100-01-01'
            FROM generate_series(1, 5000) AS i;
            ANALYZE auth.uima_refresh_families;
        "})
        .execute(postgres.pool())
        .await
        .unwrap();

        let mut holding = postgres.pool().begin().await.unwrap();
        sqlx::query("DELETE FROM auth.uima_refresh_families WHERE uid = $1")
            .bind(Uuid::from(held))
            .execute(&mut *holding)
            .await
            .unwrap();
        let purge = tokio::spawn({
            let store = store.clone();
            async move { store.purge(now).await }
        });
        waiting(&postgres, 1).await;
        let revoke = tokio::spawn({
            let store = store.clone();
            async move { store.revoke_subject(&Subject::new("user-7").unwrap()).await }
        });
        waiting(&postgres, 2).await;
        holding.commit().await.unwrap();

        let purged = purge.await.unwrap();
        let revoked = revoke.await.unwrap();

        check!(purged.is_ok(), "{purged:?}");
        check!(revoked.is_ok(), "{revoked:?}");
        for uid in [old, live, oldest] {
            check!(store.find(&token(uid)).await.unwrap() == None, "{uid}");
        }
    }

    async fn an_add_waits_for_a_rotation_of_its_family_and_is_stale(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;
        let (uid, now) = created(&store).await;
        let rotation = rotation(uid, now);
        // A rotation that moved the family and hasn't committed yet.
        let rotating = postgres.begin().await.unwrap();
        let rotated = query::rotate(
            &mut *rotating.conn().await.unwrap(),
            &store.tokens.tables,
            &rotation,
        )
        .await;
        check!(rotated.unwrap() == Written::Done);
        let again = token(FamilyUid::from(Uuid::from_u128(3)));

        let add = tokio::spawn({
            let store = store.clone();
            async move { store.add(uid, 0, &again).await }
        });
        waiting(&postgres, 1).await;
        rotating.commit().await.unwrap();

        check!(add.await.unwrap().unwrap() == Written::Stale);
        check!(store.find(&again).await.unwrap() == None);
    }

    async fn a_purge_waits_for_a_rotation_of_an_ended_family_and_keeps_it(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;
        let (uid, now) = created(&store).await;
        let ended = now + Duration::from_secs(60);
        // A rotation that moved the family's end past the purge's time and hasn't committed yet.
        let rotation = Rotation {
            idle_expires_at: ended + Duration::from_secs(60),
            ..rotation(uid, now)
        };
        let rotating = postgres.begin().await.unwrap();
        let rotated = query::rotate(
            &mut *rotating.conn().await.unwrap(),
            &store.tokens.tables,
            &rotation,
        )
        .await;
        check!(rotated.unwrap() == Written::Done);

        let purge = tokio::spawn({
            let store = store.clone();
            async move { store.purge(ended).await }
        });
        waiting(&postgres, 1).await;
        rotating.commit().await.unwrap();

        check!(purge.await.unwrap().unwrap() == 0);
        check!(let Ok(Some(_)) = store.find(&token(uid)).await);
        check!(let Ok(Some(_)) = store.find(&rotation.token).await);
    }

    async fn a_row_the_store_didn_t_write_fails_as_other(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;
        let (uid, _) = created(&store).await;
        for wrong in [
            "UPDATE auth.uima_refresh_families SET subject = ''",
            "UPDATE auth.uima_refresh_families SET subject = 'user-7', generation = 4294967296",
            "UPDATE auth.uima_refresh_families SET generation = 0;
             UPDATE auth.uima_refresh_tokens SET generation = -1",
            "UPDATE auth.uima_refresh_tokens SET generation = 0;
             UPDATE auth.uima_refresh_families SET rotated_at = '20000-01-01'",
        ] {
            sqlx::raw_sql(wrong).execute(postgres.pool()).await.unwrap();

            let found = store.find(&token(uid)).await;

            assert!(let Err(error) = found, "{wrong}");
            check!(Failure::from(error).kind() == FailureKind::Other, "{wrong}");
        }
    }

    async fn create_with_a_token_kept_already_keeps_no_family(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;
        let (uid, now) = created(&store).await;
        let family = NewFamily {
            uid: FamilyUid::generate(),
            subject: Subject::new("user-8").unwrap(),
            created_at: now,
            idle_expires_at: now + Duration::from_secs(60),
            expires_at: Some(now + Duration::from_secs(60)),
        };

        check!(store.create(&family, &token(uid)).await.is_err());

        check!(kept(&postgres).await == 1);
    }

    async fn purge_deletes_in_batches_every_sign_in_that_ended(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;
        let now = Timestamp::from_second(1_798_761_600).unwrap();
        let ended = 2 * PURGE_BATCH + 1;
        // Before them in the table, sign-ins that haven't ended.
        sqlx::query(indoc::indoc! {"
            INSERT INTO auth.uima_refresh_families
            SELECT gen_random_uuid(), 'live', 0, '2100-01-01', '2100-01-01', '2100-01-01'
            FROM generate_series(1, 20)
        "})
        .execute(postgres.pool())
        .await
        .unwrap();
        sqlx::query(indoc::indoc! {"
            INSERT INTO auth.uima_refresh_families
            SELECT gen_random_uuid(), 'ended-' || i, 0, ends_at, ends_at, ends_at
            FROM generate_series($1, 1, -1) AS i,
              LATERAL (SELECT timestamptz '2000-01-01' + i * interval '1 day') AS ended (ends_at)
        "})
        .bind(i64::try_from(ended).unwrap())
        .execute(postgres.pool())
        .await
        .unwrap();

        // The last to end is held, so the batch it is in fails, and those before it stay deleted.
        let mut holding = postgres.pool().begin().await.unwrap();
        sqlx::query("SELECT FROM auth.uima_refresh_families WHERE subject = $1 FOR UPDATE")
            .bind(format!("ended-{ended}"))
            .execute(&mut *holding)
            .await
            .unwrap();
        check!(store.purge(now).await.unwrap() == PURGE_BATCH);
        check!(store.purge(now).await.unwrap() == PURGE_BATCH);
        check!(store.purge(now).await.is_err());
        check!(kept(&postgres).await == 20 + 1);

        holding.rollback().await.unwrap();
        check!(store.purge(now).await.unwrap() == 1);
        check!(store.purge(now).await.unwrap() == 0);
        check!(kept(&postgres).await == 20);
    }

    async fn a_purge_goes_on_when_another_write_deletes_its_batch_first(postgres: &TestPostgres) {
        let (postgres, store) = isolated(postgres).await;
        let now = Timestamp::from_second(1_798_761_600).unwrap();
        let batch = i64::try_from(PURGE_BATCH).unwrap();
        sqlx::query(indoc::indoc! {"
            INSERT INTO auth.uima_refresh_families
            SELECT gen_random_uuid(), CASE WHEN i <= $1 THEN 'user-7' ELSE 'user-8' END, 0,
              ends_at, ends_at, ends_at
            FROM generate_series(1, 2 * $1 + 1) AS i,
              LATERAL (SELECT timestamptz '2000-01-01' + i * interval '1 day') AS ended (ends_at)
        "})
        .bind(batch)
        .execute(postgres.pool())
        .await
        .unwrap();
        let revoking = postgres.begin().await.unwrap();
        let revoked = query::revoke_subject(
            &mut *revoking.conn().await.unwrap(),
            &store.tokens.tables,
            &Subject::new("user-7").unwrap(),
        )
        .await;
        check!(revoked.unwrap() == PURGE_BATCH);

        let purge = tokio::spawn({
            let store = store.clone();
            async move { store.purge(now).await }
        });
        waiting(&postgres, 1).await;
        revoking.commit().await.unwrap();

        check!(purge.await.unwrap().unwrap() == PURGE_BATCH);
        check!(kept(&postgres).await == 1);
    }

    async fn stores_in_two_schemas_keep_their_sign_ins_apart(postgres: &TestPostgres) {
        let postgres = postgres.isolated().await;
        let mut stores = Vec::new();
        for schema in ["users", "admins"] {
            let schema = Schema::new(schema).unwrap();
            postgres.migrate_in(&schema, migrator()).await.unwrap();
            stores.push(PostgresRefreshTokens::new(&schema).store(postgres.clone()));
        }
        assert!(let [users, admins] = &stores[..]);
        let subject = Subject::new("user-7").unwrap();

        // The same sign-in in both, which one table would refuse.
        let (uid, now) = created(users).await;
        created(admins).await;
        for store in [users, admins] {
            let rotated = store.rotate(&rotation(uid, now)).await;
            check!(rotated.unwrap() == Written::Done);
            let again = token(FamilyUid::from(Uuid::from_u128(3)));
            check!(store.add(uid, 1, &again).await.unwrap() == Written::Done);
        }

        check!(users.revoke_subject(&subject).await.unwrap() == 1);
        check!(let Ok(Some(_)) = admins.find(&token(uid)).await);

        created(users).await;
        admins.revoke(uid).await.unwrap();
        check!(let Ok(Some(_)) = users.find(&token(uid)).await);

        created(admins).await;
        check!(users.purge(now + Duration::from_secs(60)).await.unwrap() == 1);
        check!(let Ok(Some(_)) = admins.find(&token(uid)).await);
    }

    /// The token of the family `uid`.
    fn token(uid: FamilyUid) -> TokenHash {
        let token = format!("{:064x}", Uuid::from(uid).as_u128());
        TokenHash::of(&RefreshToken::new(token).unwrap())
    }

    /// Waits until `count` statements wait on a lock in `postgres`'s database.
    async fn waiting(postgres: &Postgres, count: i64) {
        for _ in 0..1000 {
            let waiting: i64 = sqlx::query_scalar(indoc::indoc! {"
                SELECT count(*) FROM pg_stat_activity
                WHERE datname = current_database() AND wait_event_type = 'Lock'
            "})
            .fetch_one(postgres.pool())
            .await
            .unwrap();
            if waiting == count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{count} statements never waited on a lock");
    }

    /// A family kept in `store` at generation 0, and the time it was created at.
    async fn created(store: &PostgresRefreshTokenStore) -> (FamilyUid, Timestamp) {
        let now = Timestamp::from_second(1_798_761_600).unwrap();
        let uid = FamilyUid::from(Uuid::from_u128(1));
        let family = NewFamily {
            uid,
            subject: Subject::new("user-7").unwrap(),
            created_at: now,
            idle_expires_at: now + Duration::from_secs(60),
            expires_at: Some(now + Duration::from_secs(60 * 60)),
        };
        store.create(&family, &token(uid)).await.unwrap();
        (uid, now)
    }

    /// A move of the family `uid` from generation 0 at `now`.
    fn rotation(uid: FamilyUid, now: Timestamp) -> Rotation {
        Rotation {
            family: uid,
            from: 0,
            token: token(FamilyUid::from(Uuid::from_u128(2))),
            at: now,
            idle_expires_at: now + Duration::from_secs(60),
        }
    }

    /// How many sign-ins the store in `postgres`'s `auth` keeps.
    async fn kept(postgres: &Postgres) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM auth.uima_refresh_families")
            .fetch_one(postgres.pool())
            .await
            .unwrap()
    }
}
