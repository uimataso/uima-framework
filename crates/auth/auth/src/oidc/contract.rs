//! The cases an [`OidcVerifier`] passes, run by each adapter.
//!
//! A verifier only checks tokens, so a case takes the ones it checks from its
//! context, which plays the provider through [`Provider`].

use std::time::Duration;

use uima_core::PortError;
use uima_testing::{Cases, assert, check};

use super::*;

/// The provider's side of a case, which gives the tokens it issued for the verifier
/// in the same context.
pub trait Provider {
    /// A time every token below is valid at.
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

    /// A token the provider issued for another service.
    fn for_another_service(&self) -> String;

    /// A token that passes for the provider's, but that it didn't issue, such as one
    /// signed with another key.
    fn forged(&self) -> String;
}

/// A token a [`Provider`] issued, and the user a verifier gives for it.
#[derive(Debug, Clone)]
pub struct IssuedIdToken {
    pub token: String,
    pub user: VerifiedUser,
}

/// Runs every case, each on its own context from `isolated`.
pub async fn run_all<C: HasOidcVerifier + Provider>(isolated: impl AsyncFn() -> C) {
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
    let user = ctx.issued().user;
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

/// The cases for a verifier that tells when a token expires, as a real one does.
pub mod expiry {
    use uima_testing::{Cases, assert, check};

    use super::*;

    /// A [`Provider`] whose tokens expire.
    pub trait ExpiringProvider: Provider {
        /// When the token of [`issued`](Provider::issued) expires.
        fn expires_at(&self) -> Timestamp;
    }

    /// How long past a token's expiry a case takes it to be invalid, past any allowance
    /// a verifier makes for the provider's clock.
    const LONG_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

    /// Runs every case, each on its own context from `isolated`.
    pub async fn run_all<C: HasOidcVerifier + ExpiringProvider>(isolated: impl AsyncFn() -> C) {
        let mut cases = Cases::new(&isolated);
        cases.run(a_token_stays_valid_until_it_expires).await;
        cases.run(an_expired_token_is_invalid).await;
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
        let later = ctx.expires_at() + LONG_AFTER;

        let verified = verify(ctx, &issued.token, later).await;
        check!(let Err(PortError::Contract(InvalidIdToken)) = verified);
    }
}
