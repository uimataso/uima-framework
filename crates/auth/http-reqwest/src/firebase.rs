//! [`FirebaseOidcVerifier`], for users who signed in with Firebase.

use uima_auth::oidc::{InvalidIdToken, OidcIssuer, OidcVerifier, SignInProvider, VerifiedUser};
use uima_client_http_reqwest::HttpClient;
use uima_core::PortResult;
use uima_time::jiff::Timestamp;

use crate::id_token::IdTokenVerifier;

/// Verifies the ID tokens Firebase issues to a project's users, refusing anonymous
/// users.
///
/// Fails with a [`Failure`](uima_core::Failure) while Google's keys can't be
/// fetched, of kind [`Timeout`](uima_core::FailureKind::Timeout),
/// [`RateLimited`](uima_core::FailureKind::RateLimited) or
/// [`Unavailable`](uima_core::FailureKind::Unavailable), whatever Google answered.
/// A failure of the verifier itself, a bug, is
/// [`Other`](uima_core::FailureKind::Other).
#[derive(Clone, Debug)]
pub struct FirebaseOidcVerifier {
    id_tokens: IdTokenVerifier,
}

impl FirebaseOidcVerifier {
    /// Where Google publishes the keys that sign Firebase's ID tokens, as JWKs.
    ///
    /// Firebase's docs give the same keys as x509 certificates, which would need
    /// parsing.
    pub(crate) const KEYS_URL: &str =
        "https://www.googleapis.com/service_accounts/v1/jwk/securetoken@system.gserviceaccount.com";

    /// A verifier for the users of `project`, which fetches the keys through `http`.
    pub fn new(http: HttpClient, project: &FirebaseProjectId) -> Self {
        Self::with_keys_url(http, project, Self::KEYS_URL)
    }

    pub(crate) fn with_keys_url(
        http: HttpClient,
        project: &FirebaseProjectId,
        keys_url: impl Into<String>,
    ) -> Self {
        let issuer = OidcIssuer::new(format!("https://securetoken.google.com/{project}"))
            .expect("a project id makes a valid issuer");
        Self {
            id_tokens: IdTokenVerifier::new(http, issuer, project.to_string(), keys_url.into()),
        }
    }
}

impl OidcVerifier for FirebaseOidcVerifier {
    async fn verify(
        &self,
        token: &str,
        now: Timestamp,
    ) -> PortResult<VerifiedUser, InvalidIdToken> {
        let claims = self.id_tokens.verify(token, now).await?;
        let provider = claims.sign_in_provider().map(to_provider);
        Ok(VerifiedUser {
            issuer: self.id_tokens.issuer().clone(),
            subject: claims.sub,
            email: claims.email.filter(|_| claims.email_verified),
            name: claims.name,
            provider,
        })
    }
}

uima_core::text!(
    /// A Firebase project's id, such as `my-project-1a2b3`, which isn't its number.
    pub FirebaseProjectId,
    len = 1..=63,
    chars = |c| matches!(c, 'a'..='z' | '0'..='9' | '-' | '.' | ':'),
);

/// The provider Firebase names `name`.
fn to_provider(name: &str) -> SignInProvider {
    match name {
        "google.com" => SignInProvider::Google,
        "apple.com" => SignInProvider::Apple,
        _ => SignInProvider::Other(name.to_owned()),
    }
}
