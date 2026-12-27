use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;

use uima_cancel::CancelToken;
use uima_core::PortResult;
use uima_log_tracing_subscriber::testing::LogCapture;
use uima_metrics::testing::MetricsCapture;
use uima_testing::{assert, check};
use uima_time::testing::SimulatedClock;
use uima_worker::Job as _;

use super::*;
use crate::refresh::testing::MemoryRefreshTokenStore;

uima_core::uid!(
    /// A user, as a service's subject.
    UserUid
);

const IDLE: RefreshIdleTtl = RefreshIdleTtl::from_secs(60 * 60);
const MAX: RefreshMaxTtl = RefreshMaxTtl::from_secs(24 * 60 * 60);
const POLICY: RefreshPolicy = RefreshPolicy::new(IDLE).with_max(MAX);

fn issuer() -> RefreshTokenManager<MemoryRefreshTokenStore> {
    RefreshTokenManager::new(MemoryRefreshTokenStore::default(), POLICY)
}

/// `secs` seconds after a fixed time.
fn at(secs: u64) -> Timestamp {
    Timestamp::from_second(1_798_761_600).unwrap() + Duration::from_secs(secs)
}

#[tokio::test]
async fn a_refresh_gives_who_signed_in_and_the_next_token() {
    let issuer = issuer();
    let user = UserUid::generate();
    let issued = issuer.issue(&user, at(0)).await.unwrap();

    let refreshed = issuer
        .refresh::<UserUid>(&issued.token, at(60))
        .await
        .unwrap();

    check!(refreshed.subject == user);
    check!(refreshed.family == issued.family);
    check!(refreshed.token != issued.token);
    let next = issuer
        .refresh::<UserUid>(&refreshed.token, at(120))
        .await
        .unwrap();
    check!(next.subject == user);
    check!(next.family == issued.family);
}

#[tokio::test]
async fn each_sign_in_is_its_own_family() {
    let issuer = issuer();
    let user = UserUid::generate();

    let first = issuer.issue(&user, at(0)).await.unwrap();
    let second = issuer.issue(&user, at(0)).await.unwrap();

    check!(first.family != second.family);
    check!(first.token != second.token);
}

#[tokio::test]
async fn a_token_is_64_hex_characters_kept_out_of_logs() {
    let issued = issuer().issue(&UserUid::generate(), at(0)).await.unwrap();
    let token = issued.token.expose();

    check!(token.len() == 64);
    check!(token.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
    check!(!format!("{issued:?}").contains(token));
    check!(RefreshToken::new(token.to_uppercase()).is_err());
    check!(RefreshToken::new(&token[1..]).is_err());
    check!(RefreshToken::new(format!(" {token}")).is_err());
    check!(RefreshToken::new(format!("{token}\n")).is_err());
    check!(RefreshToken::new("a".repeat(65)).is_err());
    check!(RefreshToken::new(format!("{}g", &token[1..])).is_err());
}

#[tokio::test]
async fn the_store_keeps_only_each_token_s_sha_256() {
    let store = MemoryRefreshTokenStore::default();
    let issuer = RefreshTokenManager::new(store.clone(), POLICY);
    let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();

    // SHA-256 of the token's 64 characters, as `sha256sum` gives it.
    let token = RefreshToken::new("ab".repeat(32)).unwrap();
    let hash: String = TokenHash::of(&token)
        .0
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    check!(hash == "271a413bd339c5709fdceaec41f14f11e9fbfb5042d72d331c65f32b284cd09a");
    check!(
        store
            .find(&TokenHash::of(&issued.token))
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn a_spent_token_traded_again_revokes_its_sign_in() {
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let logs = LogCapture::start();
    let issuer = issuer();
    let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();
    let refreshed = issuer
        .refresh::<UserUid>(&issued.token, at(60))
        .await
        .unwrap();

    assert!(let Err(RefreshError::Reused) = issuer.refresh::<UserUid>(&issued.token, at(71)).await);

    assert!(let Err(RefreshError::Invalid) =
        issuer.refresh::<UserUid>(&refreshed.token, at(72)).await
    );
    assert!(let Err(RefreshError::Invalid) =
        issuer.refresh::<UserUid>(&issued.token, at(73)).await
    );
    check!(metrics.counter("auth_refresh_token_reuses_total", &[]) == Some(1));
    let events = logs.events();
    check!(events.len() == 1);
    check!(events[0].level == tracing::Level::WARN);
    check!(events[0].fields["family"] == issued.family.to_string());
    check!(!logs.mentions(issued.token.expose()));
}

#[tokio::test]
async fn a_token_spent_before_the_newest_is_a_reuse_even_within_the_grace() {
    let issuer = issuer();
    let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();
    let second = issuer
        .refresh::<UserUid>(&issued.token, at(60))
        .await
        .unwrap();
    issuer
        .refresh::<UserUid>(&second.token, at(61))
        .await
        .unwrap();

    assert!(let Err(RefreshError::Reused) = issuer.refresh::<UserUid>(&issued.token, at(62)).await);
}

#[tokio::test]
async fn a_token_spent_many_rotations_ago_is_a_reuse_that_signs_the_thief_out() {
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let issuer = issuer();
    let (victim, thief) = stolen(&issuer, 50).await;

    assert!(let Err(RefreshError::Reused) = issuer.refresh::<UserUid>(&victim, at(200)).await);

    check!(metrics.counter("auth_refresh_token_reuses_total", &[]) == Some(1));
    assert!(let Err(RefreshError::Invalid) = issuer.refresh::<UserUid>(&thief, at(201)).await);
}

#[tokio::test]
async fn a_sign_out_with_a_token_spent_many_rotations_ago_signs_the_thief_out() {
    let issuer = issuer();
    let (victim, thief) = stolen(&issuer, 50).await;

    issuer.revoke::<UserUid>(&victim).await.unwrap();

    assert!(let Err(RefreshError::Invalid) = issuer.refresh::<UserUid>(&thief, at(200)).await);
}

/// A thief who traded a stolen token first and refreshed `rotations` times more,
/// giving the victim's token, now spent, and the thief's newest.
async fn stolen(
    issuer: &RefreshTokenManager<MemoryRefreshTokenStore>,
    rotations: u64,
) -> (RefreshToken, RefreshToken) {
    let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();
    let mut thief = issuer
        .refresh::<UserUid>(&issued.token, at(60))
        .await
        .unwrap()
        .token;
    for secs in 1..=rotations {
        thief = issuer
            .refresh::<UserUid>(&thief, at(60 + secs))
            .await
            .unwrap()
            .token;
    }
    (issued.token, thief)
}

#[tokio::test]
async fn the_token_spent_just_before_the_newest_refreshes_again_within_the_grace() {
    let issuer = issuer();
    let user = UserUid::generate();
    let issued = issuer.issue(&user, at(0)).await.unwrap();
    let first = issuer
        .refresh::<UserUid>(&issued.token, at(60))
        .await
        .unwrap();

    let again = issuer
        .refresh::<UserUid>(&issued.token, at(69))
        .await
        .unwrap();

    check!(again.subject == user);
    check!(again.family == issued.family);
    check!(again.token != first.token);
    check!(again.expires_at == first.expires_at);
    // Either newest token refreshes; the other is then spent just before the newest.
    let next = issuer
        .refresh::<UserUid>(&first.token, at(80))
        .await
        .unwrap();
    assert!(let Err(RefreshError::Reused) = issuer.refresh::<UserUid>(&again.token, at(91)).await);
    assert!(let Err(RefreshError::Invalid) = issuer.refresh::<UserUid>(&next.token, at(92)).await);
}

#[tokio::test]
async fn the_grace_ends_10_seconds_after_the_token_was_traded() {
    let issuer = issuer();
    let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();
    issuer
        .refresh::<UserUid>(&issued.token, at(60))
        .await
        .unwrap();
    let just_before = at(70) - Duration::from_micros(1);

    check!(
        issuer
            .refresh::<UserUid>(&issued.token, just_before)
            .await
            .is_ok()
    );
    assert!(let Err(RefreshError::Reused) = issuer.refresh::<UserUid>(&issued.token, at(70)).await);
}

#[tokio::test]
async fn a_grace_given_ends_that_long_after_the_token_was_traded() {
    let issuer = RefreshTokenManager::new(
        MemoryRefreshTokenStore::default(),
        POLICY.with_grace(RefreshGrace::from_secs(30)),
    );
    let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();
    issuer
        .refresh::<UserUid>(&issued.token, at(60))
        .await
        .unwrap();
    let just_before = at(90) - Duration::from_micros(1);

    check!(
        issuer
            .refresh::<UserUid>(&issued.token, just_before)
            .await
            .is_ok()
    );
    assert!(let Err(RefreshError::Reused) = issuer.refresh::<UserUid>(&issued.token, at(90)).await);
}

#[tokio::test]
async fn without_a_grace_a_token_traded_again_revokes_its_sign_in() {
    // Right after its refresh, and a second before it, as from a node whose clock is behind.
    for again_at in [at(60), at(59)] {
        let issuer = RefreshTokenManager::new(
            MemoryRefreshTokenStore::default(),
            POLICY.with_grace(RefreshGrace::ZERO),
        );
        let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();
        let first = issuer
            .refresh::<UserUid>(&issued.token, at(60))
            .await
            .unwrap();

        assert!(
            let Err(RefreshError::Reused) = issuer.refresh::<UserUid>(&issued.token, again_at).await,
            "again at {again_at}"
        );
        assert!(
            let Err(RefreshError::Invalid) = issuer.refresh::<UserUid>(&first.token, at(61)).await,
            "again at {again_at}"
        );
    }
}

#[tokio::test]
async fn refreshes_at_once_of_one_token_each_get_a_token() {
    let issuer = issuer();
    let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();

    let (a, b, c) = tokio::join!(
        issuer.refresh::<UserUid>(&issued.token, at(60)),
        issuer.refresh::<UserUid>(&issued.token, at(60)),
        issuer.refresh::<UserUid>(&issued.token, at(60)),
    );

    let tokens_got = [a.unwrap().token, b.unwrap().token, c.unwrap().token];
    check!(tokens_got[0] != tokens_got[1]);
    check!(tokens_got[1] != tokens_got[2]);
    check!(tokens_got[0] != tokens_got[2]);
}

#[tokio::test]
async fn a_sign_in_expires_after_its_idle_ttl_without_a_refresh() {
    let issuer = issuer();
    let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();
    check!(issued.expires_at == at(3600));

    let refreshed = issuer
        .refresh::<UserUid>(&issued.token, at(3599))
        .await
        .unwrap();
    check!(refreshed.expires_at == at(3599 + 3600));

    assert!(let Err(RefreshError::Invalid) =
        issuer.refresh::<UserUid>(&refreshed.token, at(3599 + 3600)).await
    );
}

#[tokio::test]
async fn a_sign_in_expires_after_its_max_ttl_however_often_refreshed() {
    let issuer = issuer();
    let mut token = issuer
        .issue(&UserUid::generate(), at(0))
        .await
        .unwrap()
        .token;
    let day = 24 * 60 * 60;
    for secs in (3000..day).step_by(3000) {
        let refreshed = issuer.refresh::<UserUid>(&token, at(secs)).await.unwrap();
        check!(refreshed.expires_at == at(day).min(at(secs + 3600)));
        token = refreshed.token;
    }

    assert!(let Err(RefreshError::Invalid) = issuer.refresh::<UserUid>(&token, at(day)).await);
}

#[tokio::test]
async fn a_sign_in_without_a_max_ttl_lasts_while_it_is_refreshed() {
    let store = MemoryRefreshTokenStore::default();
    let issuer = RefreshTokenManager::new(store.clone(), RefreshPolicy::new(IDLE));
    let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();
    check!(issued.expires_at == at(3600));
    let found = store.find(&TokenHash::of(&issued.token)).await.unwrap();
    check!(found.map(|found| found.family.expires_at) == Some(None));

    let mut token = issued.token;
    let mut expires_at = issued.expires_at;
    let two_years = 2 * 365 * 24 * 60 * 60;
    for secs in (3000..two_years).step_by(3000) {
        let refreshed = issuer.refresh::<UserUid>(&token, at(secs)).await.unwrap();
        check!(refreshed.expires_at == at(secs + 3600));
        (token, expires_at) = (refreshed.token, refreshed.expires_at);
    }

    assert!(let Err(RefreshError::Invalid) = issuer.refresh::<UserUid>(&token, expires_at).await);
}

#[tokio::test]
async fn a_sign_in_whose_max_ttl_is_the_shorter_expires_by_it() {
    let issuer = RefreshTokenManager::new(
        MemoryRefreshTokenStore::default(),
        RefreshPolicy::new(RefreshIdleTtl::from_secs(24 * 60 * 60))
            .with_max(RefreshMaxTtl::from_secs(60 * 60)),
    );

    let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();

    check!(issued.expires_at == at(3600));
}

#[tokio::test]
async fn an_unknown_token_is_invalid() {
    let issuer = issuer();
    issuer.issue(&UserUid::generate(), at(0)).await.unwrap();
    let unknown = RefreshToken::generate();

    assert!(let Err(RefreshError::Invalid) = issuer.refresh::<UserUid>(&unknown, at(1)).await);
}

#[tokio::test]
async fn revoke_signs_out_only_the_token_s_sign_in() {
    let issuer = issuer();
    let user = UserUid::generate();
    let signed_out = issuer.issue(&user, at(0)).await.unwrap();
    let other = issuer.issue(&user, at(0)).await.unwrap();
    let rotated = issuer
        .refresh::<UserUid>(&signed_out.token, at(1))
        .await
        .unwrap();

    let revoked = issuer.revoke::<UserUid>(&rotated.token).await.unwrap();

    assert!(let Some(revoked) = revoked);
    check!(revoked.subject == user);
    check!(revoked.family == signed_out.family);
    check!(
        issuer
            .revoke::<UserUid>(&rotated.token)
            .await
            .unwrap()
            .is_none(),
        "the sign-in is gone"
    );
    check!(
        issuer
            .revoke::<UserUid>(&RefreshToken::generate())
            .await
            .unwrap()
            .is_none()
    );

    assert!(let Err(RefreshError::Invalid) =
        issuer.refresh::<UserUid>(&rotated.token, at(4)).await
    );
    check!(issuer.refresh::<UserUid>(&other.token, at(4)).await.is_ok());
}

#[tokio::test]
async fn revoke_takes_a_spent_token_without_counting_a_reuse() {
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let issuer = issuer();
    let spender = UserUid::generate();
    let spent = issuer.issue(&spender, at(0)).await.unwrap();
    let newest = issuer
        .refresh::<UserUid>(&spent.token, at(1))
        .await
        .unwrap();
    let lapsed = UserUid::generate();
    let expired = issuer.issue(&lapsed, at(0)).await.unwrap();
    assert!(let Err(RefreshError::Invalid) =
        issuer.refresh::<UserUid>(&expired.token, at(3600)).await
    );

    let spent_sign_in = issuer.revoke::<UserUid>(&spent.token).await.unwrap();
    let expired_sign_in = issuer.revoke::<UserUid>(&expired.token).await.unwrap();

    check!(
        spent_sign_in.map(|revoked| (revoked.subject, revoked.family))
            == Some((spender, spent.family))
    );
    check!(
        expired_sign_in.map(|revoked| (revoked.subject, revoked.family))
            == Some((lapsed, expired.family))
    );

    assert!(let Err(RefreshError::Invalid) =
        issuer.refresh::<UserUid>(&newest.token, at(101)).await
    );
    check!(metrics.counter("auth_refresh_token_reuses_total", &[]) == None);
}

#[tokio::test]
async fn revoke_subject_signs_out_every_sign_in_of_the_subject_only() {
    let issuer = issuer();
    let user = UserUid::generate();
    let first = issuer.issue(&user, at(0)).await.unwrap();
    let second = issuer.issue(&user, at(0)).await.unwrap();
    let other = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();

    check!(issuer.revoke_subject(&user).await.unwrap() == 2);
    let after = issuer.issue(&user, at(1)).await.unwrap();

    assert!(let Err(RefreshError::Invalid) = issuer.refresh::<UserUid>(&first.token, at(2)).await);
    assert!(let Err(RefreshError::Invalid) = issuer.refresh::<UserUid>(&second.token, at(2)).await);
    check!(issuer.refresh::<UserUid>(&other.token, at(2)).await.is_ok());
    check!(
        issuer.refresh::<UserUid>(&after.token, at(2)).await.is_ok(),
        "a sign-in issued after it stays"
    );
}

#[tokio::test]
#[should_panic(expected = "overflowed")]
async fn issue_panics_when_the_sign_in_would_expire_past_the_end_of_time() {
    let _ = issuer()
        .issue(
            &UserUid::generate(),
            Timestamp::MAX - Duration::from_secs(10),
        )
        .await;
}

#[tokio::test]
#[should_panic(expected = "overflowed")]
async fn refresh_panics_when_the_sign_in_would_expire_past_the_end_of_time() {
    let ttl = Duration::from_secs(60);
    let issuer = RefreshTokenManager::new(
        MemoryRefreshTokenStore::default(),
        RefreshPolicy::new(RefreshIdleTtl::new(ttl).unwrap())
            .with_max(RefreshMaxTtl::new(ttl).unwrap()),
    );
    let issued = issuer
        .issue(&UserUid::generate(), Timestamp::MAX - ttl)
        .await
        .unwrap();

    let _ = issuer
        .refresh::<UserUid>(&issued.token, Timestamp::MAX - Duration::from_secs(1))
        .await;
}

#[tokio::test]
async fn a_subject_kept_that_doesn_t_parse_fails_leaving_the_token_unspent() {
    let store = MemoryRefreshTokenStore::default();
    let issued = RefreshTokenManager::new(store.clone(), POLICY)
        .issue(&"not-a-uid".to_owned(), at(0))
        .await
        .unwrap();

    let refreshed = RefreshTokenManager::new(store.clone(), POLICY)
        .refresh::<UserUid>(&issued.token, at(1))
        .await;

    assert!(let Err(RefreshError::Failed(failure)) = refreshed);
    check!(failure.kind() == FailureKind::Other);
    let found = store.find(&TokenHash::of(&issued.token)).await.unwrap();
    check!(found.map(|found| found.family.generation) == Some(0));
}

#[tokio::test]
async fn a_revoke_of_a_subject_kept_that_doesn_t_parse_fails_leaving_the_sign_in() {
    let store = MemoryRefreshTokenStore::default();
    let strings = RefreshTokenManager::new(store.clone(), POLICY);
    let issued = strings.issue(&"not-a-uid".to_owned(), at(0)).await.unwrap();

    let revoked = RefreshTokenManager::new(store.clone(), POLICY)
        .revoke::<UserUid>(&issued.token)
        .await;

    assert!(let Err(failure) = revoked);
    check!(failure.kind() == FailureKind::Other);
    check!(
        strings
            .refresh::<String>(&issued.token, at(1))
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn a_token_of_a_subject_kept_that_doesn_t_parse_is_still_judged() {
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let store = MemoryRefreshTokenStore::default();
    let strings = RefreshTokenManager::new(store.clone(), POLICY);
    let spent = strings.issue(&"not-a-uid".to_owned(), at(0)).await.unwrap();
    strings
        .refresh::<String>(&spent.token, at(1))
        .await
        .unwrap();
    let expired = strings.issue(&"not-a-uid".to_owned(), at(0)).await.unwrap();
    let uids = RefreshTokenManager::new(store, POLICY);

    let reused = uids.refresh::<UserUid>(&spent.token, at(100)).await;
    let late = uids.refresh::<UserUid>(&expired.token, at(3600)).await;

    assert!(let Err(RefreshError::Reused) = reused);
    check!(metrics.counter("auth_refresh_token_reuses_total", &[]) == Some(1));
    assert!(let Err(RefreshError::Invalid) = late);
}

/// A subject that displays as `user:7` but doesn't parse from it.
#[derive(Debug)]
struct OneWay;

impl fmt::Display for OneWay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("user:7")
    }
}

impl FromStr for OneWay {
    type Err = ();

    fn from_str(_: &str) -> Result<Self, ()> {
        Err(())
    }
}

#[tokio::test]
async fn issue_refuses_a_subject_that_doesn_t_parse_back() {
    let store = MemoryRefreshTokenStore::default();
    let issuer = RefreshTokenManager::new(store.clone(), POLICY);

    let issued = issuer.issue(&OneWay, at(0)).await;

    assert!(let Err(failure) = issued);
    check!(failure.kind() == FailureKind::Other);
    check!(
        store
            .revoke_subject(&Subject::new("user:7").unwrap())
            .await
            .unwrap()
            == 0,
        "no sign-in kept"
    );
}

/// A subject whose text parses back to another subject, its lowercase.
#[derive(Debug)]
struct Lowered(String);

impl fmt::Display for Lowered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Lowered {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        Ok(Self(text.to_lowercase()))
    }
}

#[tokio::test]
async fn issue_refuses_a_subject_whose_text_parses_back_to_another() {
    let store = MemoryRefreshTokenStore::default();
    let issuer = RefreshTokenManager::new(store.clone(), POLICY);

    let issued = issuer.issue(&Lowered("User:7".to_owned()), at(0)).await;

    assert!(let Err(failure) = issued);
    check!(failure.kind() == FailureKind::Other);
    check!(
        store
            .revoke_subject(&Subject::new("User:7").unwrap())
            .await
            .unwrap()
            == 0,
        "no sign-in kept"
    );
    check!(
        issuer
            .issue(&Lowered("user:7".to_owned()), at(0))
            .await
            .is_ok(),
        "one that parses back to itself is issued"
    );
}

#[tokio::test]
async fn issue_refuses_a_subject_empty_over_255_characters_or_with_a_nul() {
    let store = MemoryRefreshTokenStore::default();
    let issuer = RefreshTokenManager::new(store.clone(), POLICY);

    for refused in [String::new(), "é".repeat(256), "user\0-7".to_owned()] {
        let issued = issuer.issue(&refused, at(0)).await;

        assert!(let Err(failure) = issued, "{refused:?}");
        check!(failure.kind() == FailureKind::Other);
        check!(
            issuer.revoke_subject(&refused).await.unwrap() == 0,
            "no sign-in kept"
        );
    }
    check!(issuer.issue(&"é".repeat(255), at(0)).await.is_ok());
}

/// A store where another refresh rotates the family first, between a find and each
/// of the first `stale` writes.
struct Racing {
    store: MemoryRefreshTokenStore,
    stale: usize,
    writes: AtomicUsize,
}

impl Racing {
    fn new(stale: usize) -> Self {
        Self {
            store: MemoryRefreshTokenStore::default(),
            stale,
            writes: AtomicUsize::new(0),
        }
    }

    /// Whether this write is one of the first `stale`.
    fn loses(&self) -> bool {
        self.writes.fetch_add(1, Ordering::SeqCst) < self.stale
    }

    /// Rotates `family` from `generation` as another refresh at `at(1)` does, so the
    /// write that lost is stale.
    async fn rotated_first(&self, family: FamilyUid, generation: u32) -> PortResult<Written> {
        let rival = Rotation {
            family,
            from: generation,
            token: TokenHash::of(&RefreshToken::generate()),
            at: at(1),
            idle_expires_at: at(1) + IDLE.get(),
        };
        self.store.rotate(&rival).await?;
        Ok(Written::Stale)
    }
}

impl RefreshTokenStore for Racing {
    async fn create(&self, family: &NewFamily, token: &TokenHash) -> PortResult<()> {
        self.store.create(family, token).await
    }

    async fn find(&self, token: &TokenHash) -> PortResult<Option<Found>> {
        self.store.find(token).await
    }

    async fn rotate(&self, rotation: &Rotation) -> PortResult<Written> {
        if self.loses() {
            return self.rotated_first(rotation.family, rotation.from).await;
        }
        self.store.rotate(rotation).await
    }

    async fn add(
        &self,
        family: FamilyUid,
        generation: u32,
        token: &TokenHash,
    ) -> PortResult<Written> {
        if self.loses() {
            return self.rotated_first(family, generation).await;
        }
        self.store.add(family, generation, token).await
    }

    async fn revoke(&self, family: FamilyUid) -> PortResult<()> {
        self.store.revoke(family).await
    }

    async fn revoke_subject(&self, subject: &Subject) -> PortResult<u64> {
        self.store.revoke_subject(subject).await
    }

    async fn purge(&self, now: Timestamp) -> PortResult<u64> {
        self.store.purge(now).await
    }
}

#[tokio::test]
async fn a_refresh_whose_rotation_another_wins_gives_a_token_of_the_new_generation() {
    let issuer = RefreshTokenManager::new(Racing::new(1), POLICY);
    let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();

    let refreshed = issuer
        .refresh::<UserUid>(&issued.token, at(1))
        .await
        .unwrap();

    check!(issuer.store.writes.load(Ordering::SeqCst) == 2);
    let found = issuer
        .store
        .store
        .find(&TokenHash::of(&refreshed.token))
        .await
        .unwrap();
    check!(found.map(|found| found.generation) == Some(1));
}

#[tokio::test]
async fn a_refresh_that_loses_both_writes_fails_as_a_conflict() {
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let issuer = RefreshTokenManager::new(Racing::new(2), POLICY);
    let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();

    let refreshed = issuer.refresh::<UserUid>(&issued.token, at(1)).await;

    assert!(let Err(RefreshError::Failed(failure)) = refreshed);
    check!(failure.kind() == FailureKind::Conflict);
    check!(issuer.store.writes.load(Ordering::SeqCst) == 2);
    check!(metrics.counter("auth_refresh_token_reuses_total", &[]) == None);
}

/// A store that pauses the next write named in `paused`, telling when it is reached
/// and waiting to be let go.
#[derive(Clone, Default)]
struct Paused {
    store: MemoryRefreshTokenStore,
    paused: Arc<Mutex<Vec<Pause>>>,
}

/// A paused write, with its name, the sender telling it is reached and the receiver
/// letting it go.
type Pause = (&'static str, oneshot::Sender<()>, oneshot::Receiver<()>);

impl Paused {
    /// Pauses the next `write`, giving a receiver told when it is reached and a sender
    /// that lets it go.
    fn pause(&self, write: &'static str) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (reached, told) = oneshot::channel();
        let (go, wait) = oneshot::channel();
        self.paused.lock().unwrap().push((write, reached, wait));
        (told, go)
    }

    async fn reach(&self, write: &'static str) {
        let paused = {
            let mut paused = self.paused.lock().unwrap();
            let at = paused.iter().position(|(name, _, _)| *name == write);
            at.map(|at| paused.remove(at))
        };
        if let Some((_, reached, wait)) = paused {
            reached.send(()).unwrap();
            wait.await.unwrap();
        }
    }
}

impl RefreshTokenStore for Paused {
    async fn create(&self, family: &NewFamily, token: &TokenHash) -> PortResult<()> {
        self.store.create(family, token).await
    }

    async fn find(&self, token: &TokenHash) -> PortResult<Option<Found>> {
        self.store.find(token).await
    }

    async fn rotate(&self, rotation: &Rotation) -> PortResult<Written> {
        self.reach("rotate").await;
        self.store.rotate(rotation).await
    }

    async fn add(
        &self,
        family: FamilyUid,
        generation: u32,
        token: &TokenHash,
    ) -> PortResult<Written> {
        self.reach("add").await;
        self.store.add(family, generation, token).await
    }

    async fn revoke(&self, family: FamilyUid) -> PortResult<()> {
        self.store.revoke(family).await
    }

    async fn revoke_subject(&self, subject: &Subject) -> PortResult<u64> {
        self.store.revoke_subject(subject).await
    }

    async fn purge(&self, now: Timestamp) -> PortResult<u64> {
        self.reach("purge").await;
        self.store.purge(now).await
    }
}

/// The output of `future`, failing the test instead of hanging when it doesn't come
/// in 5 s.
async fn soon<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .expect("it comes within 5 s")
}

#[tokio::test]
async fn a_refresh_that_loses_its_rotation_while_the_sign_in_moves_on_twice_is_no_reuse() {
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let store = Paused::default();
    let issuer = Arc::new(RefreshTokenManager::new(store.clone(), POLICY));
    let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();
    let token = RefreshToken::new(issued.token.expose()).unwrap();

    // The token is the newest when this refresh finds it, but its rotate waits.
    let (at_rotate, go) = store.pause("rotate");
    let late = tokio::spawn({
        let issuer = issuer.clone();
        async move { issuer.refresh::<UserUid>(&token, at(1)).await }
    });
    soon(at_rotate).await.unwrap();
    // Another refresh of the same token rotates first, and the client goes on with its token, so
    // the late one finds its token two generations behind.
    let first = soon(issuer.refresh::<UserUid>(&issued.token, at(1)))
        .await
        .unwrap();
    let next = soon(issuer.refresh::<UserUid>(&first.token, at(2)))
        .await
        .unwrap();
    go.send(()).unwrap();

    let late = soon(late).await.unwrap();

    assert!(let Err(RefreshError::Failed(failure)) = late);
    check!(failure.kind() == FailureKind::Conflict);
    check!(
        issuer.refresh::<UserUid>(&next.token, at(3)).await.is_ok(),
        "the sign-in goes on"
    );
    check!(metrics.counter("auth_refresh_token_reuses_total", &[]) == None);
}

#[tokio::test]
async fn a_refresh_that_loses_its_writes_while_the_sign_in_moves_on_is_no_reuse() {
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let store = Paused::default();
    let issuer = Arc::new(RefreshTokenManager::new(store.clone(), POLICY));
    let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();
    let token = RefreshToken::new(issued.token.expose()).unwrap();

    // The token is the newest when this refresh finds it, but its rotate waits.
    let (at_rotate, go) = store.pause("rotate");
    let late = tokio::spawn({
        let issuer = issuer.clone();
        async move { issuer.refresh::<UserUid>(&token, at(1)).await }
    });
    soon(at_rotate).await.unwrap();
    // Another refresh of the same token rotates first, so the late one adds instead, which waits.
    let first = soon(issuer.refresh::<UserUid>(&issued.token, at(1)))
        .await
        .unwrap();
    let (at_add, go_add) = store.pause("add");
    go.send(()).unwrap();
    soon(at_add).await.unwrap();
    // The client goes on with the first refresh's token before the late one's add.
    let next = soon(issuer.refresh::<UserUid>(&first.token, at(2)))
        .await
        .unwrap();
    go_add.send(()).unwrap();

    let late = soon(late).await.unwrap();

    assert!(let Err(RefreshError::Failed(failure)) = late);
    check!(failure.kind() == FailureKind::Conflict);
    check!(
        issuer.refresh::<UserUid>(&next.token, at(3)).await.is_ok(),
        "the sign-in goes on"
    );
    check!(metrics.counter("auth_refresh_token_reuses_total", &[]) == None);
}

#[tokio::test]
async fn the_purge_job_deletes_the_sign_ins_that_ended_by_its_clock() {
    let store = MemoryRefreshTokenStore::default();
    let issuer = RefreshTokenManager::new(store.clone(), POLICY);
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let ended = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();
    issuer
        .refresh::<UserUid>(&ended.token, at(1))
        .await
        .unwrap();
    issuer.issue(&UserUid::generate(), at(0)).await.unwrap();
    let live = issuer.issue(&UserUid::generate(), at(2)).await.unwrap();
    let mut job = PurgeJob::on(
        "purge-user-sign-ins",
        store.clone(),
        SimulatedClock::new_at(at(3601)),
    );
    let logs = LogCapture::start();

    job.run_once(&CancelToken::new()).await.unwrap();

    let events = logs.events();
    check!(events.len() == 1);
    check!(events[0].level == tracing::Level::DEBUG);
    check!(events[0].fields["purged"] == "2");
    assert!(
        let Err(RefreshError::Invalid) = issuer.refresh::<UserUid>(&ended.token, at(3700)).await,
        "a spent token of a purged sign-in is only invalid"
    );
    check!(metrics.counter("auth_refresh_token_reuses_total", &[]) == None);
    check!(logs.events().len() == 1, "nothing warned");

    check!(job.name() == "purge-user-sign-ins");
    check!(store.find(&TokenHash::of(&ended.token)).await.unwrap() == None);
    check!(
        store
            .find(&TokenHash::of(&live.token))
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn the_purge_job_stops_after_the_batch_it_is_cancelled_in() {
    let store = Paused::default();
    let issuer = RefreshTokenManager::new(store.clone(), POLICY);
    for _ in 0..3 {
        issuer.issue(&UserUid::generate(), at(0)).await.unwrap();
    }
    let clock = SimulatedClock::new_at(at(3601));
    let mut job = PurgeJob::on("purge-user-sign-ins", store.clone(), clock);
    let cancel = CancelToken::new();

    let (at_purge, go) = store.pause("purge");
    let run = tokio::spawn({
        let cancel = cancel.clone();
        async move { job.run_once(&cancel).await }
    });
    soon(at_purge).await.unwrap();
    cancel.cancel();
    tokio::time::sleep(Duration::from_millis(50)).await;
    check!(!run.is_finished(), "it waits for the batch");
    go.send(()).unwrap();

    check!(let Ok(()) = soon(run).await.unwrap());
    check!(store.purge(at(3601)).await.unwrap() == 1, "the second");
    check!(store.purge(at(3601)).await.unwrap() == 1, "the third");
    check!(
        store.purge(at(3601)).await.unwrap() == 0,
        "the first is gone"
    );
}

// A use case generic over the context serving the ports and over the store,
// spawning each call as a request handler does, so each future is `Send` for any
// of them.
#[expect(dead_code, reason = "it only has to compile")]
fn spawns_each_call<C, S>(ctx: Arc<C>, store: S, token: RefreshToken, user: UserUid)
where
    C: HasRefreshTokenIssuer + HasRefreshTokenRotator + Send + Sync + 'static,
    S: RefreshTokenStore + Clone + 'static,
{
    tokio::spawn(async move {
        let issuer = ctx.refresh_token_issuer();
        let _ = issuer.issue(&user, at(0)).await;
        let _ = ctx
            .refresh_token_rotator()
            .refresh::<UserUid>(&token, at(0))
            .await;
        let _ = issuer.revoke::<UserUid>(&token).await;
        let _ = issuer.revoke_subject(&user).await;
        let _ = PurgeJob::new("purge-sign-ins", store)
            .run_once(&CancelToken::new())
            .await;
    });
}

/// One way a `Broken` store gets sign-ins wrong.
#[cfg(feature = "testing")]
#[derive(Debug, Clone, Copy)]
enum Break {
    RotateForgets,
    WholeSeconds,
}

/// Every way a `Broken` store breaks.
#[cfg(feature = "testing")]
const BREAKS: &[Break] = &[Break::RotateForgets, Break::WholeSeconds];

#[cfg(feature = "testing")]
impl Break {
    /// The contract cases this break fails, in the order they run.
    fn fails(self) -> &'static [&'static str] {
        match self {
            Self::RotateForgets => &[
                "times_far_ahead_are_kept_to_the_microsecond",
                "rotate_moves_the_family_to_the_next_generation",
                "rotate_keeps_each_token_at_its_generation",
                "rotate_from_another_generation_is_stale",
                "rotate_of_a_revoked_or_gone_family_is_stale",
                "add_puts_a_token_beside_the_newest",
                "add_at_another_generation_is_stale",
                "purge_deletes_each_family_that_ended_with_its_tokens",
            ],
            Self::WholeSeconds => &[
                "create_keeps_a_family_at_generation_0",
                "create_keeps_a_family_without_a_max",
                "times_far_ahead_are_kept_to_the_microsecond",
                "rotate_moves_the_family_to_the_next_generation",
                "purge_deletes_each_family_that_ended_with_its_tokens",
                "families_are_kept_apart",
            ],
        }
    }
}

/// A memory store broken as `breaks` says, which the contract fails.
#[cfg(feature = "testing")]
struct Broken {
    store: MemoryRefreshTokenStore,
    breaks: Break,
}

#[cfg(feature = "testing")]
impl RefreshTokenStore for Broken {
    async fn create(&self, family: &NewFamily, token: &TokenHash) -> PortResult<()> {
        let mut family = family.clone();
        if let Break::WholeSeconds = self.breaks {
            family.created_at = whole_seconds(family.created_at);
            family.idle_expires_at = whole_seconds(family.idle_expires_at);
            family.expires_at = family.expires_at.map(whole_seconds);
        }
        self.store.create(&family, token).await
    }

    async fn find(&self, token: &TokenHash) -> PortResult<Option<Found>> {
        self.store.find(token).await
    }

    async fn rotate(&self, rotation: &Rotation) -> PortResult<Written> {
        if let Break::RotateForgets = self.breaks {
            return Ok(Written::Done);
        }
        self.store.rotate(rotation).await
    }

    async fn add(
        &self,
        family: FamilyUid,
        generation: u32,
        token: &TokenHash,
    ) -> PortResult<Written> {
        self.store.add(family, generation, token).await
    }

    async fn revoke(&self, family: FamilyUid) -> PortResult<()> {
        self.store.revoke(family).await
    }

    async fn revoke_subject(&self, subject: &Subject) -> PortResult<u64> {
        self.store.revoke_subject(subject).await
    }

    async fn purge(&self, now: Timestamp) -> PortResult<u64> {
        self.store.purge(now).await
    }
}

/// `at` cut to whole seconds.
#[cfg(feature = "testing")]
fn whole_seconds(at: Timestamp) -> Timestamp {
    Timestamp::from_second(at.as_second()).unwrap()
}

#[cfg(feature = "testing")]
#[tokio::test]
async fn the_contract_fails_each_broken_store_in_the_cases_it_breaks() {
    for &breaks in BREAKS {
        let report = contract::report_all(async move || Broken {
            store: MemoryRefreshTokenStore::default(),
            breaks,
        })
        .await;

        check!(report.failed() == breaks.fails(), "{breaks:?}");
    }
}

#[cfg(feature = "testing")]
#[tokio::test]
async fn run_all_panics_on_a_broken_store() {
    let ran = tokio::spawn(contract::run_all(async || Broken {
        store: MemoryRefreshTokenStore::default(),
        breaks: BREAKS[0],
    }))
    .await;

    check!(ran.is_err_and(|error| error.is_panic()));
}

#[cfg(feature = "testing")]
#[tokio::test]
async fn the_memory_store_passes_the_contract() {
    contract::run_all(async || MemoryRefreshTokenStore::default()).await;
    contract::concurrency::run_all(async || MemoryRefreshTokenStore::default()).await;
}

#[test]
fn an_issuer_shows_its_ttls() {
    let shown = format!("{:?}", issuer());

    check!(shown.contains(&format!("idle: {:?}", IDLE.get())));
    check!(shown.contains(&format!("max: Some({:?})", MAX.get())));
}

#[test]
fn ttls_are_a_minute_to_a_year() {
    let year = Duration::from_secs(365 * 24 * 60 * 60);
    let minute = Duration::from_secs(60);
    for (min, max) in [
        (RefreshIdleTtl::MIN.get(), RefreshIdleTtl::MAX.get()),
        (RefreshMaxTtl::MIN.get(), RefreshMaxTtl::MAX.get()),
    ] {
        check!(min == minute);
        check!(max == year);
    }
    assert!(RefreshIdleTtl::new(minute - Duration::from_secs(1)).is_err());
    assert!(RefreshMaxTtl::new(year + Duration::from_secs(1)).is_err());
}

/// A service's context, serving both ports from a field.
#[derive(uima_port_macro::HasPort)]
struct Ctx {
    #[has_port(RefreshTokenIssuer, RefreshTokenRotator)]
    refresh_tokens: RefreshTokenManager<MemoryRefreshTokenStore>,
}

/// A use case that signs a user in and refreshes, on any context serving the ports.
async fn sign_in_and_refresh<C: HasRefreshTokenIssuer + HasRefreshTokenRotator>(
    ctx: &C,
    user: &UserUid,
) -> (IssuedRefreshToken, Refreshed<UserUid>) {
    let issued = ctx.refresh_token_issuer().issue(user, at(0)).await.unwrap();
    let refreshed = ctx
        .refresh_token_rotator()
        .refresh(&issued.token, at(1))
        .await
        .unwrap();
    (issued, refreshed)
}

#[tokio::test]
async fn a_context_serves_the_issuer_and_the_rotator_as_ports() {
    let ctx = Ctx {
        refresh_tokens: issuer(),
    };
    let user = UserUid::generate();

    let (issued, refreshed) = sign_in_and_refresh(&ctx, &user).await;

    check!(refreshed.subject == user);
    check!(refreshed.family == issued.family);
    check!(refreshed.token != issued.token);
}

/// A store that borrows another, as one on a transaction borrows the transaction.
struct Borrowed<'a>(&'a MemoryRefreshTokenStore);

impl RefreshTokenStore for Borrowed<'_> {
    async fn create(&self, family: &NewFamily, token: &TokenHash) -> PortResult<()> {
        self.0.create(family, token).await
    }

    async fn find(&self, token: &TokenHash) -> PortResult<Option<Found>> {
        self.0.find(token).await
    }

    async fn rotate(&self, rotation: &Rotation) -> PortResult<Written> {
        self.0.rotate(rotation).await
    }

    async fn add(
        &self,
        family: FamilyUid,
        generation: u32,
        token: &TokenHash,
    ) -> PortResult<Written> {
        self.0.add(family, generation, token).await
    }

    async fn revoke(&self, family: FamilyUid) -> PortResult<()> {
        self.0.revoke(family).await
    }

    async fn revoke_subject(&self, subject: &Subject) -> PortResult<u64> {
        self.0.revoke_subject(subject).await
    }

    async fn purge(&self, now: Timestamp) -> PortResult<u64> {
        self.0.purge(now).await
    }
}

#[tokio::test]
async fn an_issuer_takes_a_store_that_borrows() {
    let kept = MemoryRefreshTokenStore::default();
    let user = UserUid::generate();

    let issued = RefreshTokenManager::new(Borrowed(&kept), POLICY)
        .issue(&user, at(0))
        .await
        .unwrap();

    check!(
        kept.find(&TokenHash::of(&issued.token))
            .await
            .unwrap()
            .is_some()
    );
}

/// An app's transaction, lending an issuer on the store it holds.
struct Lends(MemoryRefreshTokenStore);

impl RefreshTokenIssuerOn for Lends {
    type Issuer<'a> = RefreshTokenManager<Borrowed<'a>>;

    fn issuer_on(&self) -> RefreshTokenManager<Borrowed<'_>> {
        RefreshTokenManager::new(Borrowed(&self.0), POLICY)
    }
}

#[tokio::test]
async fn an_issuer_lent_issues_and_revokes_on_its_store() {
    let lends = Lends(MemoryRefreshTokenStore::default());
    let user = UserUid::generate();
    let kept = async |issued: &IssuedRefreshToken| {
        lends
            .0
            .find(&TokenHash::of(&issued.token))
            .await
            .unwrap()
            .is_some()
    };

    let first = lends.issue(&user, at(0)).await.unwrap();
    let second = lends.issue(&user, at(0)).await.unwrap();
    check!(kept(&first).await);

    let revoked = lends.revoke::<UserUid>(&first.token).await.unwrap();
    check!(revoked.map(|revoked| revoked.subject) == Some(user));
    check!(!kept(&first).await);
    check!(kept(&second).await);

    check!(lends.revoke_subject(&user).await.unwrap() == 1);
    check!(!kept(&second).await);
}

#[tokio::test]
async fn without_a_grace_a_refresh_that_loses_its_rotation_fails_as_a_conflict() {
    let store = Paused::default();
    let issuer = Arc::new(RefreshTokenManager::new(
        store.clone(),
        POLICY.with_grace(RefreshGrace::ZERO),
    ));
    let issued = issuer.issue(&UserUid::generate(), at(0)).await.unwrap();
    let token = RefreshToken::new(issued.token.expose()).unwrap();

    // The token is the newest when this refresh finds it, but its rotate waits.
    let (at_rotate, go) = store.pause("rotate");
    let late = tokio::spawn({
        let issuer = issuer.clone();
        async move { issuer.refresh::<UserUid>(&token, at(1)).await }
    });
    soon(at_rotate).await.unwrap();
    // Another refresh of the same token rotates first.
    let first = soon(issuer.refresh::<UserUid>(&issued.token, at(1)))
        .await
        .unwrap();
    go.send(()).unwrap();

    let late = soon(late).await.unwrap();

    assert!(let Err(RefreshError::Failed(failure)) = late);
    check!(failure.kind() == FailureKind::Conflict);
    check!(
        issuer.refresh::<UserUid>(&first.token, at(2)).await.is_ok(),
        "the sign-in goes on"
    );
}

#[test]
fn each_error_says_what_is_wrong() {
    check!(RefreshError::Invalid.to_string() == "the refresh token is unknown, revoked or expired");
    check!(
        RefreshError::Reused.to_string()
            == "the refresh token was spent before, so its sign-in is revoked"
    );
}
