use std::time::Duration;

use tokio::task::JoinHandle;
use uima_auth::refresh::{
    RefreshError, RefreshIdleTtl, RefreshMaxTtl, RefreshPolicy, RefreshToken,
    RefreshTokenIssuer as _, RefreshTokenManager, RefreshTokenRotator as _, contract,
};
use uima_client_sqlite_sqlx::InTransaction;
use uima_client_sqlite_sqlx::testing::TestSqlite;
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
    let sqlite = TestSqlite::new(&Migrator::DEFAULT).await;
    contract::run_all(async || isolated(&sqlite).await.1).await;
    contract::concurrency::run_all(async || isolated(&sqlite).await.1).await;

    // The store's own cases, on the directory the contract ran in.

    an_add_waits_for_a_rotation_of_its_family_and_is_stale(&sqlite).await;
    a_purge_waits_for_a_rotation_of_an_ended_family_and_keeps_it(&sqlite).await;
    a_row_the_store_didn_t_write_fails_as_other(&sqlite).await;
    create_with_a_token_kept_already_keeps_no_family(&sqlite).await;
    create_on_a_transaction_with_a_token_kept_already_keeps_the_transaction_s_writes(&sqlite).await;
    purge_deletes_in_batches_every_sign_in_that_ended(&sqlite).await;
    purge_finds_a_sign_in_without_a_max_by_its_idle_expiry(&sqlite).await;
    purge_finds_the_sign_ins_that_ended_by_the_index(&sqlite).await;
    stores_with_two_prefixes_keep_their_sign_ins_apart(&sqlite).await;
    a_sign_in_issued_on_a_transaction_is_kept_once_it_commits(&sqlite).await;
    revoke_subject_on_a_transaction_signs_out_once_it_commits(&sqlite).await;
    refreshes_of_one_token_on_two_transactions_at_once_each_get_a_token(&sqlite).await;
    a_reuse_found_on_a_transaction_rolls_back_with_it(&sqlite).await;
    a_refresh_waits_for_a_transaction_that_revoked_its_sign_in(&sqlite).await;
}

#[tokio::test]
async fn it_passes_the_contract_on_a_transaction() {
    let sqlite = TestSqlite::new(&Migrator::DEFAULT).await;
    // Not `concurrency`, as its one connection takes one call at a time.
    contract::run_all(async || {
        let (sqlite, store) = isolated(&sqlite).await;
        // Never committed; each case sees its own writes on it.
        let tx: &'static Sqlite<InTransaction> = Box::leak(Box::new(sqlite.begin().await.unwrap()));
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

async fn a_sign_in_issued_on_a_transaction_is_kept_once_it_commits(sqlite: &TestSqlite) {
    let (sqlite, store) = isolated(sqlite).await;
    let now = Timestamp::from_second(1_798_761_600).unwrap();

    for commits in [false, true] {
        let tx = sqlite.begin().await.unwrap();
        let issued = issuer(store.tokens.on(&tx))
            .issue(&USER.to_owned(), now)
            .await
            .unwrap();
        check!(let Ok(Some(_)) = store.tokens.on(&tx).find(&TokenHash::of(&issued.token)).await);
        // A read on the pool goes on beside the transaction, and doesn't see its writes.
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

async fn revoke_subject_on_a_transaction_signs_out_once_it_commits(sqlite: &TestSqlite) {
    let (sqlite, store) = isolated(sqlite).await;
    let now = Timestamp::from_second(1_798_761_600).unwrap();
    let issued = issuer(store.clone())
        .issue(&USER.to_owned(), now)
        .await
        .unwrap();

    for commits in [false, true] {
        let tx = sqlite.begin().await.unwrap();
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
/// once.
///
/// The second begins once the first commits, then takes the token within the grace.
async fn refreshes_of_one_token_on_two_transactions_at_once_each_get_a_token(sqlite: &TestSqlite) {
    let (sqlite, store) = isolated(sqlite).await;
    let now = Timestamp::from_second(1_798_761_600).unwrap();
    let issued = issuer(store.clone())
        .issue(&USER.to_owned(), now)
        .await
        .unwrap();
    let first = sqlite.begin().await.unwrap();
    let rotated = issuer(store.tokens.on(&first))
        .refresh::<String>(&issued.token, now + Duration::from_secs(1))
        .await
        .unwrap();

    let second = tokio::spawn({
        let (sqlite, store) = (sqlite.clone(), store.clone());
        let token = RefreshToken::new(issued.token.expose()).unwrap();
        async move {
            let tx = sqlite.begin().await.unwrap();
            let refreshed = issuer(store.tokens.on(&tx))
                .refresh::<String>(&token, now + Duration::from_secs(2))
                .await;
            tx.commit().await.unwrap();
            refreshed
        }
    });
    waits(&second).await;
    first.commit().await.unwrap();

    assert!(let Ok(again) = second.await.unwrap());
    check!(again.token != rotated.token);
    check!(again.family == rotated.family);
    for token in [&rotated.token, &again.token] {
        let found = store.find(&TokenHash::of(token)).await.unwrap();
        check!(found.map(|found| found.generation) == Some(1));
    }
}

/// The revoke of a reuse found on a transaction rolls back with it, which is why a
/// refresh goes on the pool.
///
/// The revoke of a reuse found on a transaction that is then dropped rolls back,
/// keeping the thief's sign-in.
async fn a_reuse_found_on_a_transaction_rolls_back_with_it(sqlite: &TestSqlite) {
    let (sqlite, store) = isolated(sqlite).await;
    let now = Timestamp::from_second(1_798_761_600).unwrap();
    let pool = issuer(store.clone());
    let stolen = pool.issue(&USER.to_owned(), now).await.unwrap();
    let thief = pool
        .refresh::<String>(&stolen.token, now + Duration::from_secs(1))
        .await
        .unwrap();

    let tx = sqlite.begin().await.unwrap();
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
async fn a_refresh_waits_for_a_transaction_that_revoked_its_sign_in(sqlite: &TestSqlite) {
    let (sqlite, store) = isolated(sqlite).await;
    let now = Timestamp::from_second(1_798_761_600).unwrap();
    let issued = issuer(store.clone())
        .issue(&USER.to_owned(), now)
        .await
        .unwrap();
    let tx = sqlite.begin().await.unwrap();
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
    waits(&refresh).await;
    tx.commit().await.unwrap();

    assert!(let Err(RefreshError::Invalid) = refresh.await.unwrap());
}

/// An app's migrations.
fn app() -> Migrator {
    sqlx::migrate!("./testdata/app-migrations")
}

/// A store with the prefix `auth` in a database of its own.
async fn isolated(sqlite: &TestSqlite) -> (Sqlite, SqliteRefreshTokenStore) {
    let sqlite = sqlite.isolated().await;
    let prefix = TablePrefix::new("auth").unwrap();
    // Beside another migrator's, as two crates share a prefix.
    sqlite.migrate_in(&prefix, &app()).await.unwrap();
    sqlite.migrate_in(&prefix, migrator()).await.unwrap();
    let store = SqliteRefreshTokens::new(&prefix).store(sqlite.clone());
    (sqlite, store)
}

async fn an_add_waits_for_a_rotation_of_its_family_and_is_stale(sqlite: &TestSqlite) {
    let (sqlite, store) = isolated(sqlite).await;
    let (uid, now) = created(&store).await;
    // A rotation that moved the family and hasn't committed yet.
    let rotating = sqlite.begin().await.unwrap();
    let rotated = store.tokens.on(&rotating).rotate(&rotation(uid, now)).await;
    check!(rotated.unwrap() == Written::Done);
    let again = token(FamilyUid::from(Uuid::from_u128(3)));

    let add = tokio::spawn({
        let store = store.clone();
        async move { store.add(uid, 0, &again).await }
    });
    waits(&add).await;
    rotating.commit().await.unwrap();

    check!(add.await.unwrap().unwrap() == Written::Stale);
    check!(store.find(&again).await.unwrap() == None);
}

async fn a_purge_waits_for_a_rotation_of_an_ended_family_and_keeps_it(sqlite: &TestSqlite) {
    let (sqlite, store) = isolated(sqlite).await;
    let (uid, now) = created(&store).await;
    let ended = now + Duration::from_secs(60);
    // A rotation that moved the family's end past the purge's time and hasn't committed yet.
    let rotation = Rotation {
        idle_expires_at: ended + Duration::from_secs(60),
        ..rotation(uid, now)
    };
    let rotating = sqlite.begin().await.unwrap();
    let rotated = store.tokens.on(&rotating).rotate(&rotation).await;
    check!(rotated.unwrap() == Written::Done);

    let purge = tokio::spawn({
        let store = store.clone();
        async move { store.purge(ended).await }
    });
    waits(&purge).await;
    rotating.commit().await.unwrap();

    check!(purge.await.unwrap().unwrap() == 0);
    check!(let Ok(Some(_)) = store.find(&token(uid)).await);
    check!(let Ok(Some(_)) = store.find(&rotation.token).await);
}

async fn a_row_the_store_didn_t_write_fails_as_other(sqlite: &TestSqlite) {
    let (sqlite, store) = isolated(sqlite).await;
    let (uid, _) = created(&store).await;
    for wrong in [
        "UPDATE auth_uima_refresh_families SET subject = ''",
        "UPDATE auth_uima_refresh_families SET subject = 'user-7', generation = 4294967296",
        "UPDATE auth_uima_refresh_families SET generation = 0;
         UPDATE auth_uima_refresh_tokens SET generation = -1",
        "UPDATE auth_uima_refresh_tokens SET generation = 0;
         UPDATE auth_uima_refresh_families SET rotated_at = 9223372036854775807",
        // A uid that isn't 16 bytes, moved with its tokens.
        "BEGIN;
         PRAGMA defer_foreign_keys = ON;
         UPDATE auth_uima_refresh_families SET rotated_at = 0, uid = x'01';
         UPDATE auth_uima_refresh_tokens SET family_uid = x'01';
         COMMIT",
    ] {
        sqlx::raw_sql(wrong).execute(sqlite.pool()).await.unwrap();

        let found = store.find(&token(uid)).await;

        assert!(let Err(error) = found, "{wrong}");
        check!(Failure::from(error).kind() == FailureKind::Other, "{wrong}");
    }
}

async fn create_with_a_token_kept_already_keeps_no_family(sqlite: &TestSqlite) {
    let (sqlite, store) = isolated(sqlite).await;
    let (uid, now) = created(&store).await;

    check!(store.create(&another(now), &token(uid)).await.is_err());

    check!(kept(&sqlite).await == 1);
}

/// The failed create rolls back to where it began only, so the transaction goes on
/// with what it wrote before.
async fn create_on_a_transaction_with_a_token_kept_already_keeps_the_transaction_s_writes(
    sqlite: &TestSqlite,
) {
    let (sqlite, store) = isolated(sqlite).await;
    let (uid, now) = created(&store).await;
    let tx = sqlite.begin().await.unwrap();
    let issued = issuer(store.tokens.on(&tx))
        .issue(&"user-9".to_owned(), now)
        .await
        .unwrap();

    check!(
        store
            .tokens
            .on(&tx)
            .create(&another(now), &token(uid))
            .await
            .is_err()
    );
    tx.commit().await.unwrap();

    check!(kept(&sqlite).await == 2);
    check!(let Ok(Some(_)) = store.find(&TokenHash::of(&issued.token)).await);
}

async fn purge_deletes_in_batches_every_sign_in_that_ended(sqlite: &TestSqlite) {
    let (sqlite, store) = isolated(sqlite).await;
    let now = Timestamp::from_second(1_798_761_600).unwrap();
    let ended = 2 * PURGE_BATCH + 1;
    // Before them in the table, sign-ins that haven't ended.
    sqlx::query(indoc::indoc! {"
        WITH RECURSIVE i (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM i WHERE n < 20)
        INSERT INTO auth_uima_refresh_families
        SELECT randomblob(16), 'live', 0, ?1, ?1, ?1 FROM i
    "})
    .bind(i64::MAX)
    .execute(sqlite.pool())
    .await
    .unwrap();
    // Each ended a day after the one before, the first a year ago, and kept in the reverse.
    sqlx::query(indoc::indoc! {"
        WITH RECURSIVE i (n) AS (SELECT ?1 UNION ALL SELECT n - 1 FROM i WHERE n > 1)
        INSERT INTO auth_uima_refresh_families
        SELECT randomblob(16), 'ended-' || n, 0, ?2 + n * 86400000000, ?2 + n * 86400000000,
          ?2 + n * 86400000000
        FROM i
    "})
    .bind(i64::try_from(ended).unwrap())
    .bind((now - Duration::from_secs(365 * 24 * 60 * 60)).as_microsecond())
    .execute(sqlite.pool())
    .await
    .unwrap();

    check!(store.purge(now).await.unwrap() == PURGE_BATCH);
    // The first batch was the first to end.
    check!(subjects_left(&sqlite, "ended-1").await == 0);
    check!(subjects_left(&sqlite, "ended-11").await == 1);
    check!(store.purge(now).await.unwrap() == PURGE_BATCH);
    check!(store.purge(now).await.unwrap() == 1);
    check!(store.purge(now).await.unwrap() == 0);
    check!(kept(&sqlite).await == 20);
}

async fn purge_finds_a_sign_in_without_a_max_by_its_idle_expiry(sqlite: &TestSqlite) {
    let (sqlite, store) = isolated(sqlite).await;
    let now = Timestamp::from_second(1_798_761_600).unwrap();
    let family = NewFamily {
        expires_at: None,
        ..another(now)
    };
    store.create(&family, &token(family.uid)).await.unwrap();

    check!(
        store
            .purge(family.idle_expires_at - Duration::from_micros(1))
            .await
            .unwrap()
            == 0
    );
    check!(store.purge(family.idle_expires_at).await.unwrap() == 1);
    check!(kept(&sqlite).await == 0);
}

/// A purge reads only the sign-ins that ended, rather than every sign-in, which an
/// expression that only means the same as the index's would read.
async fn purge_finds_the_sign_ins_that_ended_by_the_index(sqlite: &TestSqlite) {
    let (sqlite, store) = isolated(sqlite).await;
    let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "EXPLAIN QUERY PLAN {}",
        query::purge_statement(&store.tokens.tables)
    )))
    .bind(0_i64)
    .bind(1_i64)
    .fetch_all(sqlite.pool())
    .await
    .unwrap();
    let plan: Vec<String> = plan.into_iter().map(|(.., detail)| detail).collect();

    check!(
        plan.iter()
            .any(|step| step.contains("USING INDEX auth_uima_refresh_families_ends_at")),
        "{plan:?}"
    );
}

async fn stores_with_two_prefixes_keep_their_sign_ins_apart(sqlite: &TestSqlite) {
    let sqlite = sqlite.isolated().await;
    let mut stores = Vec::new();
    for prefix in ["users", "admins"] {
        let prefix = TablePrefix::new(prefix).unwrap();
        sqlite.migrate_in(&prefix, migrator()).await.unwrap();
        stores.push(SqliteRefreshTokens::new(&prefix).store(sqlite.clone()));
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

/// Checks that `task` waits, as on another connection's write.
async fn waits<T>(task: &JoinHandle<T>) {
    tokio::time::sleep(Duration::from_millis(100)).await;
    check!(!task.is_finished());
}

/// A family kept in `store` at generation 0, and the time it was created at.
async fn created(store: &SqliteRefreshTokenStore) -> (FamilyUid, Timestamp) {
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

/// A new family of another subject, created at `now`.
fn another(now: Timestamp) -> NewFamily {
    NewFamily {
        uid: FamilyUid::generate(),
        subject: Subject::new("user-8").unwrap(),
        created_at: now,
        idle_expires_at: now + Duration::from_secs(60),
        expires_at: Some(now + Duration::from_secs(60)),
    }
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

/// How many sign-ins the store with the prefix `auth` in `sqlite` keeps.
async fn kept(sqlite: &Sqlite) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM auth_uima_refresh_families")
        .fetch_one(sqlite.pool())
        .await
        .unwrap()
}

/// How many sign-ins of `subject` the store with the prefix `auth` in `sqlite`
/// keeps.
async fn subjects_left(sqlite: &Sqlite, subject: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM auth_uima_refresh_families WHERE subject = ?1")
        .bind(subject.to_owned())
        .fetch_one(sqlite.pool())
        .await
        .unwrap()
}
