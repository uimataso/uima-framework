//! The cases a [`RefreshTokenStore`] passes, run by each adapter.

use std::time::Duration;

use uima_testing::{Cases, check};

use super::*;
use crate::refresh::RefreshToken;

/// How many times a case of writes at once runs, each a new chance for them to
/// interleave.
const AT_ONCE: usize = 20;

/// Runs every case, each on its own store from `isolated`.
pub async fn run_all<S: RefreshTokenStore>(isolated: impl AsyncFn() -> S) {
    let mut cases = Cases::new(&isolated);
    cases.run(create_keeps_a_family_at_generation_0).await;
    cases.run(create_keeps_a_family_without_a_max).await;
    cases.run(find_of_an_unknown_token_is_none).await;
    cases.run(times_far_ahead_are_kept_to_the_microsecond).await;
    cases
        .run(rotate_moves_the_family_to_the_next_generation)
        .await;
    cases.run(rotate_keeps_each_token_at_its_generation).await;
    cases.run(rotate_from_another_generation_is_stale).await;
    cases.run(rotate_of_a_revoked_or_gone_family_is_stale).await;
    cases.run(rotates_at_once_move_the_family_once).await;
    cases.run(add_puts_a_token_beside_the_newest).await;
    cases.run(add_at_another_generation_is_stale).await;
    cases.run(add_to_a_revoked_or_gone_family_is_stale).await;
    cases.run(revoke_deletes_the_family_with_its_tokens).await;
    cases.run(revoke_subject_deletes_only_its_families).await;
    cases
        .run(purge_deletes_each_family_that_ended_with_its_tokens)
        .await;
    cases.run(families_are_kept_apart).await;
    cases.run(subjects_are_kept_as_given).await;
    cases.run(rotate_and_revoke_at_once_leave_no_token).await;
    cases
        .run(rotate_and_revoke_subject_at_once_leave_no_token)
        .await;
    cases.run(rotate_and_purge_at_once_leave_no_token).await;
}

/// Runs every case but those calling the store at once, for a store on one
/// transaction, whose one connection takes one call at a time.
pub async fn run_one_at_a_time<S: RefreshTokenStore>(isolated: impl AsyncFn() -> S) {
    let mut cases = Cases::new(&isolated);
    cases.run(create_keeps_a_family_at_generation_0).await;
    cases.run(create_keeps_a_family_without_a_max).await;
    cases.run(find_of_an_unknown_token_is_none).await;
    cases.run(times_far_ahead_are_kept_to_the_microsecond).await;
    cases
        .run(rotate_moves_the_family_to_the_next_generation)
        .await;
    cases.run(rotate_keeps_each_token_at_its_generation).await;
    cases.run(rotate_from_another_generation_is_stale).await;
    cases.run(rotate_of_a_revoked_or_gone_family_is_stale).await;
    cases.run(add_puts_a_token_beside_the_newest).await;
    cases.run(add_at_another_generation_is_stale).await;
    cases.run(add_to_a_revoked_or_gone_family_is_stale).await;
    cases.run(revoke_deletes_the_family_with_its_tokens).await;
    cases.run(revoke_subject_deletes_only_its_families).await;
    cases
        .run(purge_deletes_each_family_that_ended_with_its_tokens)
        .await;
    cases.run(families_are_kept_apart).await;
    cases.run(subjects_are_kept_as_given).await;
}

async fn create_keeps_a_family_at_generation_0(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let (family, token) = created(store, "user-7").await?;

    let found = store.find(&token).await?;
    check!(
        found
            == Some(Found {
                family: kept(&family),
                generation: 0
            })
    );
    Ok(())
}

async fn create_keeps_a_family_without_a_max(store: &impl RefreshTokenStore) -> anyhow::Result<()> {
    let family = NewFamily {
        expires_at: None,
        ..new_family("user-7")
    };
    let first = token();
    store.create(&family, &first).await?;

    let found = store.find(&first).await?;
    check!(found.map(|found| found.family) == Some(kept(&family)));
    Ok(())
}

async fn find_of_an_unknown_token_is_none(store: &impl RefreshTokenStore) -> anyhow::Result<()> {
    created(store, "user-7").await?;

    check!(store.find(&token()).await? == None);
    Ok(())
}

async fn times_far_ahead_are_kept_to_the_microsecond(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    // Odd microseconds past 2^53, which a 64-bit float no longer counts one by one.
    let past = |micros: i64| Timestamp::from_microsecond((1 << 53) + micros);
    let last = Timestamp::from_second(Timestamp::MAX.as_second())? - Duration::from_micros(1);
    let family = NewFamily {
        created_at: past(1)?,
        idle_expires_at: past(3)?,
        expires_at: Some(last),
        ..new_family("user-7")
    };
    let first = token();
    store.create(&family, &first).await?;

    check!(
        store.find(&first).await?
            == Some(Found {
                family: kept(&family),
                generation: 0
            })
    );

    let rotation = Rotation {
        at: past(5)?,
        idle_expires_at: past(7)?,
        ..rotation(&family, 0)
    };
    store.rotate(&rotation).await?;

    let rotated = Family {
        generation: 1,
        rotated_at: rotation.at,
        idle_expires_at: rotation.idle_expires_at,
        ..kept(&family)
    };
    check!(store.find(&first).await?.map(|found| found.family) == Some(rotated));

    // Ends a microsecond after it, at a time a float rounds the first's end up to.
    let later = NewFamily {
        uid: FamilyUid::generate(),
        idle_expires_at: past(8)?,
        ..family
    };
    store.create(&later, &token()).await?;
    check!(
        store.purge(past(6)?).await? == 0,
        "a microsecond before the first ends"
    );
    check!(store.purge(past(7)?).await? == 1, "the first, as it ends");
    check!(store.purge(past(8)?).await? == 1, "the later, as it ends");
    Ok(())
}

async fn rotate_moves_the_family_to_the_next_generation(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let (family, first) = created(store, "user-7").await?;
    let rotation = rotation(&family, 0);

    check!(store.rotate(&rotation).await? == Written::Done);

    let rotated = Family {
        generation: 1,
        rotated_at: rotation.at,
        idle_expires_at: rotation.idle_expires_at,
        ..kept(&family)
    };
    check!(
        store.find(&first).await?
            == Some(Found {
                family: rotated.clone(),
                generation: 0
            })
    );
    check!(
        store.find(&rotation.token).await?
            == Some(Found {
                family: rotated,
                generation: 1
            })
    );
    Ok(())
}

async fn rotate_keeps_each_token_at_its_generation(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let (family, first) = created(store, "user-7").await?;
    let mut tokens = vec![first];
    for from in 0..4 {
        let rotation = rotation(&family, from);
        check!(store.rotate(&rotation).await? == Written::Done);
        tokens.push(rotation.token);
    }

    for (generation, token) in (0..).zip(&tokens) {
        let found = store.find(token).await?;
        check!(
            found.map(|found| (found.generation, found.family.generation)) == Some((generation, 4))
        );
    }
    Ok(())
}

async fn rotate_from_another_generation_is_stale(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let (family, first) = created(store, "user-7").await?;
    store.rotate(&rotation(&family, 0)).await?;
    // At the generation the stale rotation is from.
    created(store, "user-8").await?;
    let ahead = rotation(&family, 2);
    let behind = rotation(&family, 0);

    check!(store.rotate(&ahead).await? == Written::Stale);
    check!(store.rotate(&behind).await? == Written::Stale);

    check!(store.find(&ahead.token).await? == None);
    check!(store.find(&behind.token).await? == None);
    check!(
        store
            .find(&first)
            .await?
            .map(|found| found.family.generation)
            == Some(1)
    );
    Ok(())
}

async fn rotate_of_a_revoked_or_gone_family_is_stale(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let (family, first) = created(store, "user-7").await?;
    store.revoke(family.uid).await?;
    let revoked = rotation(&family, 0);
    let gone = rotation(&new_family("user-7"), 0);

    check!(store.rotate(&revoked).await? == Written::Stale);
    check!(store.rotate(&gone).await? == Written::Stale);

    check!(store.find(&revoked.token).await? == None);
    check!(store.find(&gone.token).await? == None);
    check!(store.find(&first).await? == None);
    Ok(())
}

async fn rotates_at_once_move_the_family_once(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let (family, first) = created(store, "user-7").await?;
    let [a, b, c, d] = [(); 4].map(|()| rotation(&family, 0));
    let written = tokio::join!(
        store.rotate(&a),
        store.rotate(&b),
        store.rotate(&c),
        store.rotate(&d)
    );
    let written = [written.0?, written.1?, written.2?, written.3?];

    check!(
        written
            .iter()
            .filter(|&&written| written == Written::Done)
            .count()
            == 1
    );
    check!(
        store
            .find(&first)
            .await?
            .map(|found| found.family.generation)
            == Some(1)
    );
    Ok(())
}

async fn add_puts_a_token_beside_the_newest(store: &impl RefreshTokenStore) -> anyhow::Result<()> {
    let (family, _) = created(store, "user-7").await?;
    let rotation = rotation(&family, 0);
    store.rotate(&rotation).await?;
    let again = token();

    check!(store.add(family.uid, 1, &again).await? == Written::Done);

    let newest = store.find(&rotation.token).await?;
    check!(newest.as_ref().map(|found| found.generation) == Some(1));
    check!(
        store.find(&again).await? == newest,
        "the family as it was before the add"
    );
    Ok(())
}

async fn add_at_another_generation_is_stale(store: &impl RefreshTokenStore) -> anyhow::Result<()> {
    let (family, _) = created(store, "user-7").await?;
    store.rotate(&rotation(&family, 0)).await?;
    let (behind, ahead) = (token(), token());

    check!(store.add(family.uid, 0, &behind).await? == Written::Stale);
    check!(store.add(family.uid, 2, &ahead).await? == Written::Stale);

    check!(store.find(&behind).await? == None);
    check!(store.find(&ahead).await? == None);
    Ok(())
}

async fn add_to_a_revoked_or_gone_family_is_stale(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let (family, _) = created(store, "user-7").await?;
    store.revoke(family.uid).await?;
    // At the generation the stale adds are for.
    created(store, "user-8").await?;
    let (revoked, gone) = (token(), token());

    check!(store.add(family.uid, 0, &revoked).await? == Written::Stale);
    check!(store.add(FamilyUid::generate(), 0, &gone).await? == Written::Stale);

    check!(store.find(&revoked).await? == None);
    check!(store.find(&gone).await? == None);
    Ok(())
}

async fn revoke_deletes_the_family_with_its_tokens(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let (family, first) = created(store, "user-7").await?;
    let rotation = rotation(&family, 0);
    store.rotate(&rotation).await?;
    let again = token();
    store.add(family.uid, 1, &again).await?;

    store.revoke(family.uid).await?;
    store.revoke(family.uid).await?;
    store.revoke(FamilyUid::generate()).await?;

    for token in [first, rotation.token, again] {
        check!(store.find(&token).await? == None);
    }
    check!(store.purge(at(1000)).await? == 0, "nothing left to purge");
    Ok(())
}

async fn revoke_subject_deletes_only_its_families(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let (revoked_before, first) = created(store, "user-7").await?;
    store.revoke(revoked_before.uid).await?;
    let (second_family, second) = created(store, "user-7").await?;
    let rotated = rotation(&second_family, 0);
    store.rotate(&rotated).await?;
    let (_, third) = created(store, "user-7").await?;
    let mut others = Vec::new();
    for other in [
        "user-70",
        "User-7",
        "user-7 ",
        "user-7\u{3000}",
        " user-7",
        "%",
    ] {
        others.push(created(store, other).await?.1);
    }

    // No subject's text is a pattern of another's.
    check!(store.revoke_subject(&subject("user_7")).await? == 0);
    check!(store.revoke_subject(&subject("user-%")).await? == 0);
    check!(store.revoke_subject(&subject("user-7")).await? == 2);

    for token in [first, second, rotated.token, third] {
        check!(store.find(&token).await? == None);
    }
    for other in &others {
        check!(store.find(other).await?.is_some());
    }
    check!(store.revoke_subject(&subject("user-7")).await? == 0);
    Ok(())
}

async fn purge_deletes_each_family_that_ended_with_its_tokens(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let now = at(100);
    let tick = Duration::from_micros(1);
    // A family rotated once to `idle_expires_at`, from a far one.
    let ending = async |idle_expires_at, expires_at| {
        let family = NewFamily {
            idle_expires_at: at(1000),
            expires_at,
            ..new_family("user-7")
        };
        let first = token();
        store.create(&family, &first).await?;
        let rotation = rotation(&family, 0);
        store
            .rotate(&Rotation {
                idle_expires_at,
                ..rotation.clone()
            })
            .await?;
        anyhow::Ok([first, rotation.token])
    };
    // A family never rotated, idle until `idle_expires_at`.
    let unrotated = async |idle_expires_at| {
        let family = NewFamily {
            idle_expires_at,
            expires_at: Some(at(1000)),
            ..new_family("user-7")
        };
        let first = token();
        store.create(&family, &first).await?;
        anyhow::Ok([first, first])
    };
    let far = Some(at(1000));
    let ended = [
        ending(now, far).await?,
        ending(at(1000), Some(now)).await?,
        ending(at(50), Some(at(60))).await?,
        ending(now, None).await?,
        unrotated(now).await?,
    ];
    let live = [
        ending(now + tick, far).await?,
        ending(at(1000), Some(now + tick)).await?,
        ending(now + tick, None).await?,
        unrotated(now + tick).await?,
    ];

    check!(purge_all(store, now).await? == 5);

    for token in ended.iter().flatten() {
        check!(store.find(token).await? == None);
    }
    for token in live.iter().flatten() {
        check!(store.find(token).await?.is_some());
    }
    check!(store.purge(now).await? == 0);
    Ok(())
}

async fn families_are_kept_apart(store: &impl RefreshTokenStore) -> anyhow::Result<()> {
    let (family, first) = created(store, "user-7").await?;
    let (other, other_token) = created(store, "user-7").await?;

    let untouched = Some(Found {
        family: kept(&other),
        generation: 0,
    });

    store.rotate(&rotation(&family, 0)).await?;
    store.add(family.uid, 1, &token()).await?;
    check!(store.find(&other_token).await? == untouched);

    store.revoke(family.uid).await?;
    check!(store.find(&first).await? == None);
    check!(store.find(&other_token).await? == untouched);
    Ok(())
}

async fn subjects_are_kept_as_given(store: &impl RefreshTokenStore) -> anyhow::Result<()> {
    for text in [
        "é".repeat(255),
        " user\t7\u{3000}".to_owned(),
        "🦀".to_owned(),
    ] {
        let (family, token) = created(store, &text).await?;

        let found = store.find(&token).await?;
        check!(found.map(|found| found.family.subject) == Some(family.subject));
    }
    Ok(())
}

async fn rotate_and_revoke_at_once_leave_no_token(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    for _ in 0..AT_ONCE {
        let (family, first) = created(store, "user-7").await?;
        let rotation = rotation(&family, 0);

        let (rotated, revoked) = tokio::join!(store.rotate(&rotation), store.revoke(family.uid));
        rotated?;
        revoked?;

        check!(store.find(&first).await? == None);
        check!(store.find(&rotation.token).await? == None);
    }
    Ok(())
}

async fn rotate_and_revoke_subject_at_once_leave_no_token(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    for _ in 0..AT_ONCE {
        let (family, first) = created(store, "user-7").await?;
        let rotation = rotation(&family, 0);

        let (rotated, revoked) = tokio::join!(
            store.rotate(&rotation),
            store.revoke_subject(&family.subject)
        );
        rotated?;
        check!(revoked? == 1);

        check!(store.find(&first).await? == None);
        check!(store.find(&rotation.token).await? == None);
    }
    Ok(())
}

async fn rotate_and_purge_at_once_leave_no_token(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    for _ in 0..AT_ONCE {
        let (family, first) = created(store, "user-7").await?;
        let rotation = rotation(&family, 0);

        let (rotated, purged) = tokio::join!(store.rotate(&rotation), store.purge(at(1000)));
        rotated?;
        check!(purged? == 1);

        check!(store.find(&first).await? == None);
        check!(store.find(&rotation.token).await? == None);
    }
    Ok(())
}

/// Purges `store` until none is left, and gives how many it deleted.
async fn purge_all(store: &impl RefreshTokenStore, now: Timestamp) -> anyhow::Result<u64> {
    let mut purged = 0;
    loop {
        match store.purge(now).await? {
            0 => return Ok(purged),
            batch => purged += batch,
        }
    }
}

/// A new family of `subject`, kept in `store`, and its first token.
async fn created(
    store: &impl RefreshTokenStore,
    subject: &str,
) -> anyhow::Result<(NewFamily, TokenHash)> {
    let family = new_family(subject);
    let token = token();
    store.create(&family, &token).await?;
    Ok((family, token))
}

/// A family of `subject` created at [`at`]`(0)`, not kept yet.
fn new_family(subject: &str) -> NewFamily {
    NewFamily {
        uid: FamilyUid::generate(),
        subject: self::subject(subject),
        created_at: at(0),
        idle_expires_at: at(10),
        expires_at: Some(at(30)),
    }
}

/// `family` as the store keeps it once created.
fn kept(family: &NewFamily) -> Family {
    Family {
        uid: family.uid,
        subject: family.subject.clone(),
        generation: 0,
        rotated_at: family.created_at,
        idle_expires_at: family.idle_expires_at,
        expires_at: family.expires_at,
    }
}

/// A move of `family` from `from` with a new token, at [`at`]`(5)`.
fn rotation(family: &NewFamily, from: u32) -> Rotation {
    Rotation {
        family: family.uid,
        from,
        token: token(),
        at: at(5),
        idle_expires_at: at(15),
    }
}

/// `text` as a subject.
fn subject(text: &str) -> Subject {
    Subject::new(text).expect("a contract's subject is a subject")
}

/// A new token's hash.
fn token() -> TokenHash {
    TokenHash::of(&RefreshToken::generate())
}

/// `secs` seconds and some microseconds after a fixed time, so a store that drops
/// microseconds fails.
fn at(secs: i64) -> Timestamp {
    Timestamp::from_microsecond(1_798_761_600_123_457 + secs * 1_000_000)
        .expect("a time in 2027 is in range")
}
