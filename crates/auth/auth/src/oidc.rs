//! [`OidcVerifier`], which checks who signed in with an OpenID Connect provider,
//! such as Firebase.
//!
//! The app signs the user in with the provider and sends the ID token it gets to
//! the service, which verifies it once and issues the user tokens of its own.
//!
//! # Examples
//!
//! ```
//! use uima_auth::oidc::{HasOidcVerifier, InvalidIdToken, OidcVerifier as _, VerifiedUser};
//! use uima_core::{Failure, PortError};
//! use uima_time::{Clock as _, HasClock};
//!
//! enum SignInError {
//!     /// A 401.
//!     InvalidIdToken,
//!     /// A 503 when the provider can't be reached.
//!     Failed(Failure),
//! }
//!
//! async fn sign_in<Ctx>(ctx: &Ctx, id_token: &str) -> Result<VerifiedUser, SignInError>
//! where
//!     Ctx: HasOidcVerifier + HasClock,
//! {
//!     let now = ctx.clock().now();
//!     match ctx.oidc_verifier().verify(id_token, now).await {
//!         Ok(user) => Ok(user),
//!         Err(PortError::Contract(InvalidIdToken)) => Err(SignInError::InvalidIdToken),
//!         Err(PortError::Failed(failure)) => Err(SignInError::Failed(failure)),
//!     }
//! }
//! ```

use std::future::Future;

use uima_core::PortResult;
use uima_time::jiff::Timestamp;

#[cfg(feature = "testing")]
pub mod contract;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

/// Checks the ID tokens a provider issues to the service's users.
#[uima_port_macro::has_port]
pub trait OidcVerifier: Send + Sync {
    /// The user that `token` says signed in, checked to be from the provider, for this
    /// service, and valid at `now`.
    ///
    /// A token stays valid until it expires, even after the provider disables the user.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Contract`](uima_core::PortError::Contract) of
    /// [`InvalidIdToken`] when the token isn't one the provider issued for this
    /// service, or isn't valid at `now`, and with
    /// [`PortError::Failed`](uima_core::PortError::Failed) when the check can't be
    /// made, such as when the provider's keys can't be fetched.
    fn verify(
        &self,
        token: &str,
        now: Timestamp,
    ) -> impl Future<Output = PortResult<VerifiedUser, InvalidIdToken>> + Send;
}

/// The error for a token that the provider didn't issue for this service, or that
/// has expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the ID token is invalid")]
pub struct InvalidIdToken;

/// A user as a provider knows them, whom `issuer` and `subject` together identify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedUser {
    /// Who issued the token, in the same form for every token of one user where the
    /// provider uses several.
    pub issuer: OidcIssuer,
    /// Whom the provider issued the token to.
    pub subject: OidcSubject,
    /// The user's email, which is `None` unless the provider says that the user has
    /// verified it.
    ///
    /// It can change, so it doesn't identify the user.
    pub email: Option<String>,
    /// The name the user goes by.
    pub name: Option<String>,
    /// What the user signed in with this time, or `None` when the verifier can't tell.
    pub provider: Option<SignInProvider>,
}

uima_core::text!(
    /// Who issued a token, such as its `iss`, of 1 to 255 printable ASCII characters
    /// other than a space, kept as given.
    pub OidcIssuer,
    len = 1..=255,
    chars = |c| c.is_ascii_graphic(),
    trim = false,
);

uima_core::text!(
    /// Whom a provider issued a token to, its `sub` as the token has it, whitespace
    /// included, of 1 to 255 characters without a NUL.
    pub OidcSubject,
    len = 1..=255,
    chars = |c| c != '\0',
    trim = false,
);

/// What a user signed in with.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SignInProvider {
    Google,
    Apple,
    /// Another, by the name the token has for it, such as `password`, and never one
    /// that has a variant of its own.
    Other(String),
}

#[cfg(test)]
mod tests {
    use uima_testing::{assert, check};

    use super::*;

    #[test]
    fn issuer_is_up_to_255_printable_ascii_characters_kept_as_given() {
        let longest = format!("https://{}", "a".repeat(247));
        for issuer in [
            "https://accounts.google.com",
            "accounts.google.com",
            &longest,
        ] {
            assert!(let Ok(parsed) = OidcIssuer::new(issuer));
            check!(parsed.as_str() == issuer);
        }
        let too_long = format!("{longest}a");
        for invalid in [
            "",
            " https://a",
            "https://a b",
            "https://ä",
            "https://a\0",
            &too_long,
        ] {
            check!(OidcIssuer::new(invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn subject_is_up_to_255_characters_kept_as_the_token_has_it() {
        for subject in [" alice ".to_owned(), "é".repeat(255)] {
            assert!(let Ok(parsed) = OidcSubject::new(subject.as_str()));
            check!(parsed.as_str() == subject);
        }
        check!(OidcSubject::new("é".repeat(256)).is_err());
    }

    #[test]
    fn the_error_says_the_token_is_invalid() {
        check!(InvalidIdToken.to_string() == "the ID token is invalid");
    }
}
