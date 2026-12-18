//! [`IdTokenVerifier`], which checks ID tokens in the form Firebase issues them.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use jsonwebtoken::dangerous::insecure_decode;
use jsonwebtoken::{Algorithm, Validation};
use serde::{Deserialize, Deserializer};
use tracing::debug;
use uima_auth::oidc::{InvalidIdToken, OidcIssuer, OidcSubject};
use uima_client_http_reqwest::HttpClient;
use uima_core::{PortError, PortResult};
use uima_time::jiff::Timestamp;

use crate::keys::Keys;

/// Verifies the ID tokens, in Firebase's form, that `issuer` issues for `audience`.
#[derive(Clone)]
pub(crate) struct IdTokenVerifier {
    keys: Arc<Keys>,
    validation: Validation,
    issuer: OidcIssuer,
    audience: String,
}

impl IdTokenVerifier {
    /// How far the issuer's clock may be from ours.
    const CLOCK_SKEW: Duration = Duration::from_secs(60);

    pub(crate) fn new(
        http: HttpClient,
        issuer: OidcIssuer,
        audience: String,
        keys_url: String,
    ) -> Self {
        // Checks only the signature, as `check` checks the claims it proves.
        let mut validation = Validation::new(Algorithm::RS256);
        validation.required_spec_claims.clear();
        validation.validate_exp = false;
        validation.validate_aud = false;

        Self {
            keys: Arc::new(Keys::new(http, keys_url)),
            validation,
            issuer,
            audience,
        }
    }

    /// Who issues the tokens it verifies.
    pub(crate) fn issuer(&self) -> &OidcIssuer {
        &self.issuer
    }

    /// The claims of `token`, checked to be from the issuer and valid at `now`.
    pub(crate) async fn verify(
        &self,
        token: &str,
        now: Timestamp,
    ) -> PortResult<Claims, InvalidIdToken> {
        // The claims are checked before the signature that proves them, so a token that fails
        // anyway doesn't fetch the keys.
        let unverified = insecure_decode::<Claims>(token)
            .map_err(|_| refuse("isn't an ID token with the claims it needs"))?;
        if unverified.header.alg != Algorithm::RS256 {
            return Err(refuse("isn't signed with RS256"));
        }
        self.check(&unverified.claims, now).map_err(refuse)?;
        let kid = unverified
            .header
            .kid
            .ok_or_else(|| refuse("names no key"))?;

        let key = self.keys.get(kid).await.map_err(PortError::Failed)?;
        let key = key.ok_or_else(|| refuse("names a key the issuer doesn't have"))?;

        let verified = jsonwebtoken::decode::<Claims>(token, &key, &self.validation)
            .map_err(|_| refuse("doesn't verify with its key"))?;
        Ok(verified.claims)
    }

    /// Why `claims` are refused at `now`, if they are.
    fn check(&self, claims: &Claims, now: Timestamp) -> Result<(), &'static str> {
        let (Ok(earliest), Ok(latest)) = (
            now.checked_sub(Self::CLOCK_SKEW),
            now.checked_add(Self::CLOCK_SKEW),
        ) else {
            return Err("is checked at a time too near either end of time");
        };
        if claims.iss != self.issuer.as_str() {
            Err("is from another issuer")
        } else if claims.aud != self.audience {
            Err("is for another audience")
        } else if claims.exp <= earliest {
            Err("has expired")
        } else if claims.iat > latest || claims.auth_time > latest {
            Err("is from the future")
        } else if claims.sign_in_provider() == Some("anonymous") {
            Err("is an anonymous user's")
        } else {
            Ok(())
        }
    }
}

/// Shows only the issuer and audience, since the rest is the fetched keys and
/// settings.
impl fmt::Debug for IdTokenVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdTokenVerifier")
            .field("issuer", &self.issuer)
            .field("audience", &self.audience)
            .finish_non_exhaustive()
    }
}

/// What an ID token says.
#[derive(Deserialize)]
pub(crate) struct Claims {
    iss: String,
    #[serde(deserialize_with = "subject")]
    pub(crate) sub: OidcSubject,
    aud: String,
    #[serde(with = "uima_time::jiff::fmt::serde::timestamp::second::required")]
    exp: Timestamp,
    #[serde(with = "uima_time::jiff::fmt::serde::timestamp::second::required")]
    iat: Timestamp,
    #[serde(with = "uima_time::jiff::fmt::serde::timestamp::second::required")]
    auth_time: Timestamp,
    pub(crate) email: Option<String>,
    #[serde(default)]
    pub(crate) email_verified: bool,
    pub(crate) name: Option<String>,
    firebase: Option<FirebaseClaim>,
}

impl Claims {
    pub(crate) fn sign_in_provider(&self) -> Option<&str> {
        self.firebase.as_ref()?.sign_in_provider.as_deref()
    }
}

/// What Firebase adds.
#[derive(Deserialize)]
struct FirebaseClaim {
    sign_in_provider: Option<String>,
}

fn refuse(reason: &'static str) -> PortError<InvalidIdToken> {
    debug!(reason, "refused an ID token");
    PortError::Contract(InvalidIdToken)
}

fn subject<'de, D: Deserializer<'de>>(deserializer: D) -> Result<OidcSubject, D::Error> {
    OidcSubject::new(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
}
