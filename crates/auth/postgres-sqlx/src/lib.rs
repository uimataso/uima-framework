//! [`PostgresRefreshTokenStore`], a [`RefreshTokenStore`] that keeps sign-ins in Postgres tables.
//!
//! # Examples
//!
//! ```no_run
//! # async fn run(postgres: uima_client_postgres_sqlx::PostgresClient) -> anyhow::Result<()> {
//! use uima_auth::refresh::{RefreshIdleTtl, RefreshMaxTtl, RefreshTokenIssuer};
//! use uima_auth_postgres_sqlx::{PostgresRefreshTokenStore, migrator};
//! use uima_core::Uuid;
//!
//! postgres.migrate(migrator()).await?;
//!
//! let issuer = RefreshTokenIssuer::<_, Uuid>::new(
//!     PostgresRefreshTokenStore::new(postgres),
//!     RefreshIdleTtl::from_secs(30 * 24 * 60 * 60),
//!     RefreshMaxTtl::from_secs(365 * 24 * 60 * 60),
//! );
//! # Ok(())
//! # }
//! ```

use std::sync::LazyLock;

use sqlx::migrate::Migrator;
use uima_auth::refresh::{
    Family, FamilyUid, Found, NewFamily, RefreshTokenStore, Rotation, Subject, TokenHash, Written,
};
use uima_client_postgres_sqlx::{PgContext as _, PostgresClient};
use uima_core::{Failure, FailureKind, HasUnitOfWork as _, PortResult, UnitOfWork as _, Uuid};
use uima_time::jiff::Timestamp;

/// The migrations that make the `uima_refresh_families` and `uima_refresh_tokens` tables,
/// recorded in `_uima_auth_migrations` apart from the app's own, so the app runs them with
/// [`PostgresClient::migrate`] beside its own.
///
/// A later release adds migrations that the release before keeps working with, as instances of
/// both run during a rolling deploy.
pub fn migrator() -> &'static Migrator {
    static MIGRATOR: LazyLock<Migrator> = LazyLock::new(|| {
        let mut migrator = sqlx::migrate!("./migrations");
        migrator.dangerous_set_table_name("_uima_auth_migrations");
        migrator
    });
    &MIGRATOR
}

/// A [`RefreshTokenStore`] on the `uima_refresh_families` and `uima_refresh_tokens` tables, which
/// [`migrator`] makes.
///
/// Each write is whole or not at all, and a family's row lock orders the writes to it.
#[derive(Debug, Clone)]
pub struct PostgresRefreshTokenStore {
    postgres: PostgresClient,
}

impl PostgresRefreshTokenStore {
    /// A store on `postgres`, whose database must have run [`migrator`].
    pub fn new(postgres: PostgresClient) -> Self {
        Self { postgres }
    }
}

impl RefreshTokenStore for PostgresRefreshTokenStore {
    async fn create(&self, family: &NewFamily, token: &TokenHash) -> PortResult<()> {
        query::create(self.postgres.pool(), family, token).await
    }

    async fn find(&self, token: &TokenHash) -> PortResult<Option<Found>> {
        query::find(self.postgres.pool(), token).await
    }

    async fn rotate(&self, rotation: &Rotation) -> PortResult<Written> {
        // Locks the family first, so the rotation's statement, which forgets tokens, starts after
        // an add to the family commits and sees its token.
        let tx = self.postgres.begin().await?;
        if !query::lock_at(&mut *tx.conn().await?, rotation.family, rotation.from).await? {
            tx.rollback().await?;
            return Ok(Written::Stale);
        }
        let written = query::rotate(&mut *tx.conn().await?, rotation).await?;
        tx.commit().await?;
        Ok(written)
    }

    async fn add(
        &self,
        family: FamilyUid,
        generation: u32,
        token: &TokenHash,
    ) -> PortResult<Written> {
        query::add(self.postgres.pool(), family, generation, token).await
    }

    async fn revoke(&self, family: FamilyUid) -> PortResult<()> {
        query::revoke(self.postgres.pool(), family).await
    }

    async fn revoke_subject(&self, subject: &Subject) -> PortResult<u64> {
        query::revoke_subject(self.postgres.pool(), subject).await
    }

    async fn purge(&self, now: Timestamp) -> PortResult<u64> {
        query::purge(self.postgres.pool(), now).await
    }
}

mod query {
    use indoc::indoc;
    use sqlx::PgExecutor;

    use super::*;

    /// Keeps `family` at generation 0 with `token`.
    pub async fn create<'c>(
        e: impl PgExecutor<'c>,
        family: &NewFamily,
        token: &TokenHash,
    ) -> PortResult<()> {
        sqlx::query(indoc! {"
            WITH family AS (
              INSERT INTO uima_refresh_families
                (uid, subject, generation, rotated_at, idle_expires_at, expires_at)
              VALUES (
                $1, $2, 0,
                timestamptz 'epoch' + $3 * interval '1 microsecond',
                timestamptz 'epoch' + $4 * interval '1 microsecond',
                timestamptz 'epoch' + $5 * interval '1 microsecond'
              )
              RETURNING uid
            )
            INSERT INTO uima_refresh_tokens (hash, family_uid, generation)
            SELECT $6, uid, 0 FROM family
        "})
        .bind(Uuid::from(family.uid))
        .bind(family.subject.as_str())
        .bind(micros(family.created_at))
        .bind(micros(family.idle_expires_at))
        .bind(micros(family.expires_at))
        .bind(token.as_bytes().as_slice())
        .execute(e)
        .await
        .pg_context(format!("failed to create the sign-in {}", family.uid))?;
        Ok(())
    }

    /// The family of `token` and the generation it was issued at.
    pub async fn find<'c>(e: impl PgExecutor<'c>, token: &TokenHash) -> PortResult<Option<Found>> {
        let row: Option<(Uuid, String, i64, i64, i64, i64, i64)> = sqlx::query_as(indoc! {"
            SELECT
              family.uid,
              family.subject,
              family.generation,
              (extract(epoch FROM family.rotated_at) * 1000000)::int8,
              (extract(epoch FROM family.idle_expires_at) * 1000000)::int8,
              (extract(epoch FROM family.expires_at) * 1000000)::int8,
              token.generation
            FROM uima_refresh_tokens AS token
            JOIN uima_refresh_families AS family ON family.uid = token.family_uid
            WHERE token.hash = $1
        "})
        .bind(token.as_bytes().as_slice())
        .fetch_optional(e)
        .await
        .pg_context("failed to find a refresh token")?;

        let Some((uid, subject, generation, rotated_at, idle_expires_at, expires_at, token)) = row
        else {
            return Ok(None);
        };
        let family = Family {
            uid: uid.into(),
            subject: Subject::new(subject).map_err(kept_wrong)?,
            generation: generation_of(generation)?,
            rotated_at: timestamp(rotated_at)?,
            idle_expires_at: timestamp(idle_expires_at)?,
            expires_at: timestamp(expires_at)?,
        };
        Ok(Some(Found {
            family,
            generation: generation_of(token)?,
        }))
    }

    /// Locks `family` against writes until the transaction ends, giving whether it is at
    /// `generation`.
    pub async fn lock_at<'c>(
        e: impl PgExecutor<'c>,
        family: FamilyUid,
        generation: u32,
    ) -> PortResult<bool> {
        let locked = sqlx::query(indoc! {"
            SELECT FROM uima_refresh_families
            WHERE uid = $1 AND generation = $2
            FOR NO KEY UPDATE
        "})
        .bind(Uuid::from(family))
        .bind(i64::from(generation))
        .fetch_optional(e)
        .await
        .pg_context(format!("failed to lock the sign-in {family}"))?;
        Ok(locked.is_some())
    }

    /// Moves the family on, locked at `rotation.from` by [`lock_at`], with its new token,
    /// forgetting the tokens before `rotation.keep_from`.
    pub async fn rotate<'c>(e: impl PgExecutor<'c>, rotation: &Rotation) -> PortResult<Written> {
        let written = sqlx::query(indoc! {"
            WITH moved AS (
              UPDATE uima_refresh_families
              SET generation = generation + 1,
                rotated_at = timestamptz 'epoch' + $2 * interval '1 microsecond',
                idle_expires_at = timestamptz 'epoch' + $3 * interval '1 microsecond'
              WHERE uid = $1
              RETURNING uid, generation
            ),
            forgotten AS (
              DELETE FROM uima_refresh_tokens AS token
              USING moved
              WHERE token.family_uid = moved.uid AND token.generation < $4
            )
            INSERT INTO uima_refresh_tokens (hash, family_uid, generation)
            SELECT $5, uid, generation FROM moved
        "})
        .bind(Uuid::from(rotation.family))
        .bind(micros(rotation.at))
        .bind(micros(rotation.idle_expires_at))
        .bind(i64::from(rotation.keep_from))
        .bind(rotation.token.as_bytes().as_slice())
        .execute(e)
        .await
        .pg_context(format!("failed to rotate the sign-in {}", rotation.family))?;
        Ok(written_by(written.rows_affected()))
    }

    /// Adds `token` to the family at `generation`, holding the family's row so that a rotation
    /// waits for it.
    pub async fn add<'c>(
        e: impl PgExecutor<'c>,
        family: FamilyUid,
        generation: u32,
        token: &TokenHash,
    ) -> PortResult<Written> {
        let written = sqlx::query(indoc! {"
            WITH family AS (
              SELECT uid, generation FROM uima_refresh_families
              WHERE uid = $1 AND generation = $2
              FOR SHARE
            )
            INSERT INTO uima_refresh_tokens (hash, family_uid, generation)
            SELECT $3, uid, generation FROM family
        "})
        .bind(Uuid::from(family))
        .bind(i64::from(generation))
        .bind(token.as_bytes().as_slice())
        .execute(e)
        .await
        .pg_context(format!("failed to add a token to the sign-in {family}"))?;
        Ok(written_by(written.rows_affected()))
    }

    /// Deletes `family` with its tokens.
    pub async fn revoke<'c>(e: impl PgExecutor<'c>, family: FamilyUid) -> PortResult<()> {
        sqlx::query("DELETE FROM uima_refresh_families WHERE uid = $1")
            .bind(Uuid::from(family))
            .execute(e)
            .await
            .pg_context(format!("failed to revoke the sign-in {family}"))?;
        Ok(())
    }

    /// Deletes each family of `subject` with its tokens, giving how many.
    pub async fn revoke_subject<'c>(e: impl PgExecutor<'c>, subject: &Subject) -> PortResult<u64> {
        let deleted = sqlx::query("DELETE FROM uima_refresh_families WHERE subject = $1")
            .bind(subject.as_str())
            .execute(e)
            .await
            .pg_context("failed to revoke a subject's sign-ins")?;
        Ok(deleted.rows_affected())
    }

    /// Deletes each family that ended at or before `now` with its tokens, giving how many.
    pub async fn purge<'c>(e: impl PgExecutor<'c>, now: Timestamp) -> PortResult<u64> {
        let deleted = sqlx::query(indoc! {"
            DELETE FROM uima_refresh_families
            WHERE LEAST(idle_expires_at, expires_at)
              <= timestamptz 'epoch' + $1 * interval '1 microsecond'
        "})
        .bind(micros(now))
        .execute(e)
        .await
        .pg_context("failed to purge the sign-ins that ended")?;
        Ok(deleted.rows_affected())
    }

    /// Whether a write of `rows` rows wrote; a stale one writes none.
    fn written_by(rows: u64) -> Written {
        if rows == 0 {
            Written::Stale
        } else {
            Written::Done
        }
    }

    /// `at` in microseconds since the Unix epoch, as a `timestamptz` keeps it.
    fn micros(at: Timestamp) -> i64 {
        at.as_microsecond()
    }

    /// The time `micros` microseconds after the Unix epoch.
    fn timestamp(micros: i64) -> Result<Timestamp, Failure> {
        Timestamp::from_microsecond(micros).map_err(kept_wrong)
    }

    /// A generation as the store keeps it.
    fn generation_of(kept: i64) -> Result<u32, Failure> {
        u32::try_from(kept).map_err(kept_wrong)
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
}

#[cfg(test)]
mod tests {
    use uima_auth::refresh::contract;
    use uima_client_postgres_sqlx::testing::TestPostgres;

    use super::*;

    #[tokio::test]
    async fn it_passes_the_contract() {
        // Beside an app's migrations, as an app runs them.
        let app = sqlx::migrate!("./testdata/app-migrations");
        let postgres = TestPostgres::start_with_migrators(&[&app, migrator()]).await;
        contract::run_all(async || PostgresRefreshTokenStore::new(postgres.isolated().await)).await;
    }
}
