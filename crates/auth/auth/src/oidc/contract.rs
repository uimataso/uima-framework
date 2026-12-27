//! The cases an [`OidcVerifier`] passes, run by each adapter.
//!
//! A verifier only checks tokens, so a case takes the ones it checks from its
//! context, which plays the provider through [`Provider`]. An adapter also runs
//! [`expiry`] when its verifier checks a token's times, with its context also
//! implementing [`ExpiringProvider`](expiry::ExpiringProvider).
//!
//! In `uima-auth-http-reqwest`, `passes_the_contract` shows the shape, with a
//! context that holds the verifier with `#[has_port(OidcVerifier)]` and implements
//! both traits, and a test that calls `run_all` and `expiry::run_all` on it.

use std::time::Duration;

use uima_core::PortError;
use uima_testing::{Cases, Report, assert, check};

use super::*;

/// The provider's side of a case, which gives the tokens it issued for the verifier
/// in the same context.
pub trait Provider {
    /// A time the issued tokens are valid at.
    fn now(&self) -> Timestamp;

    /// A token the provider issued for this service, and the user the verifier gives
    /// for it, one with an email they have verified.
    fn issued(&self) -> IssuedIdToken;

    /// Another token the provider issued for this service to the user of
    /// [`issued`](Self::issued).
    fn issued_again(&self) -> String;

    /// A token the provider issued for this service to another user.
    fn issued_to_another_user(&self) -> String;

    /// A token the provider issued for this service to the user of
    /// [`issued`](Self::issued), saying they haven't verified their email.
    fn with_an_unverified_email(&self) -> String;

    /// A token the provider issued for another service, otherwise valid at
    /// [`now`](Self::now).
    fn for_another_service(&self) -> String;

    /// A token that passes for the provider's, but that it didn't issue, such as one
    /// signed with another key, otherwise valid at [`now`](Self::now).
    fn forged(&self) -> String;
}

/// A token a [`Provider`] issued, and the user a verifier gives for it.
#[derive(Debug, Clone)]
pub struct IssuedIdToken {
    /// The token, as the app sends it to the service.
    pub token: String,
    /// The user the verifier gives for the token.
    pub user: VerifiedUser,
}

/// Runs every case, each on its own context from `isolated`.
///
/// # Panics
///
/// When any case fails, once every case has run, listing each failed one.
pub async fn run_all<C: HasOidcVerifier + Provider>(isolated: impl AsyncFn() -> C) {
    report_all(isolated).await.assert_all_passed();
}

/// Runs every case as [`run_all`] does, and reports each one's outcome rather than
/// failing.
pub(crate) async fn report_all<C: HasOidcVerifier + Provider>(
    isolated: impl AsyncFn() -> C,
) -> Report {
    let mut cases = Cases::new(&isolated);
    cases
        .run(a_token_issued_for_the_service_gives_its_user)
        .await;
    cases
        .run(tokens_of_one_user_give_one_issuer_and_subject)
        .await;
    cases.run(an_unverified_email_is_left_out).await;
    cases.run(a_token_for_another_service_is_invalid).await;
    cases
        .run(a_token_the_provider_didn_t_issue_is_invalid)
        .await;
    cases.into_report()
}

/// The cases for a verifier that tells when a token expires, as a real one does.
///
/// They take the token of [`issued`](Provider::issued) to be valid at
/// [`now`](Provider::now) and a second before
/// [`expires_at`](expiry::ExpiringProvider::expires_at), and refused 5 minutes
/// after `expires_at` and 5 minutes before
/// [`issued_at`](expiry::ExpiringProvider::issued_at). So a verifier allows less
/// than 5 minutes for the provider's clock being off.
pub mod expiry {
    use uima_testing::{Cases, assert, check};

    use super::*;

    /// How far outside a token's lifetime a case takes it to be invalid, past any
    /// allowance a verifier makes for the provider's clock.
    const FAR_OUTSIDE: Duration = Duration::from_secs(5 * 60);

    /// A [`Provider`] whose tokens expire.
    pub trait ExpiringProvider: Provider {
        /// When the token of [`issued`](Provider::issued) was issued.
        fn issued_at(&self) -> Timestamp;

        /// When the token of [`issued`](Provider::issued) expires.
        fn expires_at(&self) -> Timestamp;
    }

    /// Runs every case, each on its own context from `isolated`.
    ///
    /// # Panics
    ///
    /// When any case fails, once every case has run, listing each failed one.
    pub async fn run_all<C: HasOidcVerifier + ExpiringProvider>(isolated: impl AsyncFn() -> C) {
        let mut cases = Cases::new(&isolated);
        cases.run(a_token_stays_valid_until_it_expires).await;
        cases.run(an_expired_token_is_invalid).await;
        cases.run(a_token_is_invalid_before_it_is_issued).await;
    }

    async fn a_token_stays_valid_until_it_expires<C: HasOidcVerifier + ExpiringProvider>(ctx: &C) {
        let issued = ctx.issued();
        let last = ctx.expires_at() - Duration::from_secs(1);

        for at in [ctx.now(), last] {
            let verified = verify(ctx, &issued.token, at).await;
            assert!(let Ok(user) = verified, "{at}");
            check!(user == issued.user, "{at}");
        }
    }

    async fn an_expired_token_is_invalid<C: HasOidcVerifier + ExpiringProvider>(ctx: &C) {
        let issued = ctx.issued();
        let later = ctx.expires_at() + FAR_OUTSIDE;
        // Valid first, so a verifier that keeps what it verified has it at hand.
        user_of(ctx, &issued.token).await;

        let verified = verify(ctx, &issued.token, later).await;
        check!(let Err(PortError::Contract(InvalidIdToken)) = verified);
    }

    async fn a_token_is_invalid_before_it_is_issued<C: HasOidcVerifier + ExpiringProvider>(
        ctx: &C,
    ) {
        let issued = ctx.issued();
        let earlier = ctx.issued_at() - FAR_OUTSIDE;
        // Valid first, so a verifier that keeps what it verified has it at hand.
        user_of(ctx, &issued.token).await;

        let verified = verify(ctx, &issued.token, earlier).await;
        check!(let Err(PortError::Contract(InvalidIdToken)) = verified);
    }
}

async fn a_token_issued_for_the_service_gives_its_user<C: HasOidcVerifier + Provider>(ctx: &C) {
    let issued = ctx.issued();

    for _ in 0..2 {
        let verified = verify(ctx, &issued.token, ctx.now()).await;
        assert!(let Ok(user) = verified);
        check!(user == issued.user);
    }
}

async fn tokens_of_one_user_give_one_issuer_and_subject<C: HasOidcVerifier + Provider>(ctx: &C) {
    let user = ctx.issued().user;

    let again = user_of(ctx, &ctx.issued_again()).await;
    check!((&again.issuer, &again.subject) == (&user.issuer, &user.subject));
    let another = user_of(ctx, &ctx.issued_to_another_user()).await;
    check!((&another.issuer, &another.subject) != (&user.issuer, &user.subject));
}

async fn an_unverified_email_is_left_out<C: HasOidcVerifier + Provider>(ctx: &C) {
    // Verified first, so a verifier that keeps its users has this one at hand.
    let user = user_of(ctx, &ctx.issued().token).await;
    assert!(
        user.email.is_some(),
        "the provider's user has a verified email"
    );

    let unverified = user_of(ctx, &ctx.with_an_unverified_email()).await;

    check!(unverified.email == None);
    check!((&unverified.issuer, &unverified.subject) == (&user.issuer, &user.subject));
}

async fn a_token_for_another_service_is_invalid<C: HasOidcVerifier + Provider>(ctx: &C) {
    let verified = verify(ctx, &ctx.for_another_service(), ctx.now()).await;

    check!(let Err(PortError::Contract(InvalidIdToken)) = verified);
}

async fn a_token_the_provider_didn_t_issue_is_invalid<C: HasOidcVerifier + Provider>(ctx: &C) {
    for token in [ctx.forged(), String::new()] {
        let verified = verify(ctx, &token, ctx.now()).await;
        check!(let Err(PortError::Contract(InvalidIdToken)) = verified, "{token:?}");
    }
}

/// The user `token` gives at the provider's `now`.
async fn user_of<C: HasOidcVerifier + Provider>(ctx: &C, token: &str) -> VerifiedUser {
    let verified = verify(ctx, token, ctx.now()).await;
    assert!(let Ok(user) = verified, "{token}");
    user
}

async fn verify<C: HasOidcVerifier>(
    ctx: &C,
    token: &str,
    now: Timestamp,
) -> PortResult<VerifiedUser, InvalidIdToken> {
    ctx.oidc_verifier().verify(token, now).await
}
