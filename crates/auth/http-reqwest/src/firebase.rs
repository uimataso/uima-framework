//! [`FirebaseOidcVerifier`], for users who signed in with Firebase.

use uima_auth::oidc::{InvalidIdToken, OidcIssuer, OidcVerifier, SignInProvider, VerifiedUser};
use uima_client_http_reqwest::HttpClient;
use uima_core::PortResult;
use uima_time::jiff::Timestamp;

use crate::id_token::IdTokenVerifier;

/// Verifies the ID tokens Firebase issues to a project's users.
///
/// It fetches the keys that sign them when a token first needs one, and keeps them for as long as
/// Google says. Clones share the keys. While the keys can't be fetched, a token that needs them
/// fails with a [`Failure`](uima_core::Failure).
///
/// It logs why it refuses a token at `DEBUG`, such as another issuer when the project id is
/// another project's. It refuses anonymous users, and the unsigned tokens of Firebase's emulator.
#[derive(Clone)]
pub struct FirebaseOidcVerifier {
    id_tokens: IdTokenVerifier,
    issuer: OidcIssuer,
}

impl FirebaseOidcVerifier {
    /// Where Google publishes the keys that sign Firebase's ID tokens.
    const KEYS_URL: &str =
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
            id_tokens: IdTokenVerifier::new(
                http,
                issuer.to_string(),
                project.to_string(),
                keys_url.into(),
            ),
            issuer,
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
        Ok(VerifiedUser {
            issuer: self.issuer.clone(),
            subject: claims.sub,
            email: claims.email.filter(|_| claims.email_verified),
            name: claims.name,
            provider: claims
                .firebase
                .and_then(|firebase| firebase.sign_in_provider)
                .map(to_provider),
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
fn to_provider(name: String) -> SignInProvider {
    match name.as_str() {
        "google.com" => SignInProvider::Google,
        "apple.com" => SignInProvider::Apple,
        _ => SignInProvider::Other(name),
    }
}
