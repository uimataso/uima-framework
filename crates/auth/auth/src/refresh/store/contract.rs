//! The cases a [`RefreshTokenStore`] passes, run by each adapter.

use std::time::Duration;

use uima_testing::{check, run_case};

use super::*;
use crate::refresh::RefreshToken;

/// Runs every case, each on its own store from `isolated`.
pub async fn run_all<S: RefreshTokenStore>(isolated: impl AsyncFn() -> S) {
    run_case(&isolated, create_keeps_a_family_at_generation_0).await;
    run_case(&isolated, find_of_an_unknown_token_is_none).await;
    run_case(&isolated, rotate_moves_the_family_to_the_next_generation).await;
    run_case(&isolated, rotate_from_another_generation_is_stale).await;
    run_case(&isolated, rotate_of_a_revoked_or_gone_family_is_stale).await;
    run_case(&isolated, rotates_at_once_move_the_family_once).await;
    run_case(&isolated, add_puts_a_token_beside_the_newest).await;
    run_case(&isolated, add_at_another_generation_is_stale).await;
    run_case(&isolated, add_to_a_revoked_or_gone_family_is_stale).await;
    run_case(&isolated, revoke_keeps_the_first_time).await;
    run_case(
        &isolated,
        revoke_subject_revokes_only_its_families_not_revoked_yet,
    )
    .await;
    run_case(
        &isolated,
        purge_deletes_each_family_that_ended_with_its_tokens,
    )
    .await;
    run_case(&isolated, families_are_kept_apart).await;
}

pub async fn create_keeps_a_family_at_generation_0(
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

pub async fn find_of_an_unknown_token_is_none(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    created(store, "user-7").await?;

    check!(store.find(&token()).await? == None);
    Ok(())
}

pub async fn rotate_moves_the_family_to_the_next_generation(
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

pub async fn rotate_from_another_generation_is_stale(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let (family, first) = created(store, "user-7").await?;
    store.rotate(&rotation(&family, 0)).await?;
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

pub async fn rotate_of_a_revoked_or_gone_family_is_stale(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let (family, first) = created(store, "user-7").await?;
    store.revoke(family.uid, at(1)).await?;
    let revoked = rotation(&family, 0);
    let gone = rotation(&new_family("user-7"), 0);

    check!(store.rotate(&revoked).await? == Written::Stale);
    check!(store.rotate(&gone).await? == Written::Stale);

    check!(store.find(&revoked.token).await? == None);
    check!(store.find(&gone.token).await? == None);
    check!(
        store
            .find(&first)
            .await?
            .map(|found| found.family.generation)
            == Some(0)
    );
    Ok(())
}

pub async fn rotates_at_once_move_the_family_once(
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

pub async fn add_puts_a_token_beside_the_newest(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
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

pub async fn add_at_another_generation_is_stale(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let (family, _) = created(store, "user-7").await?;
    store.rotate(&rotation(&family, 0)).await?;
    let (behind, ahead) = (token(), token());

    check!(store.add(family.uid, 0, &behind).await? == Written::Stale);
    check!(store.add(family.uid, 2, &ahead).await? == Written::Stale);

    check!(store.find(&behind).await? == None);
    check!(store.find(&ahead).await? == None);
    Ok(())
}

pub async fn add_to_a_revoked_or_gone_family_is_stale(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let (family, _) = created(store, "user-7").await?;
    store.revoke(family.uid, at(1)).await?;
    let (revoked, gone) = (token(), token());

    check!(store.add(family.uid, 0, &revoked).await? == Written::Stale);
    check!(store.add(FamilyUid::generate(), 0, &gone).await? == Written::Stale);

    check!(store.find(&revoked).await? == None);
    check!(store.find(&gone).await? == None);
    Ok(())
}

pub async fn revoke_keeps_the_first_time(store: &impl RefreshTokenStore) -> anyhow::Result<()> {
    let (family, token) = created(store, "user-7").await?;

    store.revoke(family.uid, at(1)).await?;
    store.revoke(family.uid, at(2)).await?;
    store.revoke(FamilyUid::generate(), at(2)).await?;

    let revoked_at = store
        .find(&token)
        .await?
        .and_then(|found| found.family.revoked_at);
    check!(revoked_at == Some(at(1)));
    Ok(())
}

pub async fn revoke_subject_revokes_only_its_families_not_revoked_yet(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let (revoked_before, first) = created(store, "user-7").await?;
    store.revoke(revoked_before.uid, at(1)).await?;
    let (_, second) = created(store, "user-7").await?;
    let (_, third) = created(store, "user-7").await?;
    let mut others = Vec::new();
    for other in ["user-70", "User-7", "user-7 ", "user-7\u{3000}", " user-7"] {
        others.push(created(store, other).await?.1);
    }

    check!(store.revoke_subject("user-7", at(2)).await? == 2);

    let revoked_at = async |token| {
        let found = store.find(token).await?;
        anyhow::Ok(found.and_then(|found| found.family.revoked_at))
    };
    check!(revoked_at(&first).await? == Some(at(1)));
    check!(revoked_at(&second).await? == Some(at(2)));
    check!(revoked_at(&third).await? == Some(at(2)));
    for other in &others {
        check!(revoked_at(other).await? == None);
    }
    Ok(())
}

pub async fn purge_deletes_each_family_that_ended_with_its_tokens(
    store: &impl RefreshTokenStore,
) -> anyhow::Result<()> {
    let now = at(100);
    let tick = Duration::from_micros(1);
    // A family rotated once to `idle_expires_at`, from a far one.
    let ending = async |idle_expires_at, expires_at, revoked_at: Option<Timestamp>| {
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
        if let Some(revoked_at) = revoked_at {
            store.revoke(family.uid, revoked_at).await?;
        }
        anyhow::Ok([first, rotation.token])
    };
    // A family never rotated, idle until `idle_expires_at`.
    let unrotated = async |idle_expires_at| {
        let family = NewFamily {
            idle_expires_at,
            expires_at: at(1000),
            ..new_family("user-7")
        };
        let first = token();
        store.create(&family, &first).await?;
        anyhow::Ok([first, first])
    };
    let far = at(1000);
    let ended = [
        ending(now, far, None).await?,
        ending(far, now, None).await?,
        ending(far, far, Some(now)).await?,
        ending(at(50), at(60), Some(at(40))).await?,
        unrotated(now).await?,
    ];
    let live = [
        ending(now + tick, far, None).await?,
        ending(far, now + tick, None).await?,
        ending(far, far, Some(now + tick)).await?,
        unrotated(now + tick).await?,
    ];

    check!(store.purge(now).await? == 5);

    for token in ended.iter().flatten() {
        check!(store.find(token).await? == None);
    }
    for token in live.iter().flatten() {
        check!(store.find(token).await?.is_some());
    }
    check!(store.purge(now).await? == 0);
    Ok(())
}

pub async fn families_are_kept_apart(store: &impl RefreshTokenStore) -> anyhow::Result<()> {
    let (family, first) = created(store, "user-7").await?;
    let (other, other_token) = created(store, "user-7").await?;

    store.rotate(&rotation(&family, 0)).await?;
    store.add(family.uid, 1, &token()).await?;
    store.revoke(family.uid, at(2)).await?;

    check!(store.find(&first).await?.map(|found| found.family.uid) == Some(family.uid));
    let other_found = store.find(&other_token).await?;
    check!(
        other_found
            == Some(Found {
                family: kept(&other),
                generation: 0
            })
    );
    Ok(())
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
        subject: subject.to_owned(),
        created_at: at(0),
        idle_expires_at: at(10),
        expires_at: at(30),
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
        revoked_at: None,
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

/// A new token's hash.
fn token() -> TokenHash {
    TokenHash::of(&RefreshToken::generate())
}

/// `secs` seconds and some microseconds after a fixed time, so a store that drops microseconds
/// fails.
fn at(secs: i64) -> Timestamp {
    Timestamp::from_microsecond(1_798_761_600_123_457 + secs * 1_000_000)
        .expect("a time in 2027 is in range")
}
