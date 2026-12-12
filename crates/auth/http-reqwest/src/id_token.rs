//! [`IdTokenVerifier`], which checks one issuer's ID tokens.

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

/// Verifies the ID tokens `issuer` issues for `audience`, by the keys it publishes.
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
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_issuer(&[issuer.as_str()]);
        validation.set_audience(&[&audience]);
        // By default only `exp` is required.
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        // `check` checks the expiry, against the time `verify` is given.
        validation.validate_exp = false;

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

    /// Fails with the reason when `claims` aren't for this issuer and audience, at `now`, or are an
    /// anonymous user's.
    fn check(&self, claims: &Claims, now: Timestamp) -> Result<(), &'static str> {
        let earliest = now - Self::CLOCK_SKEW;
        let latest = now + Self::CLOCK_SKEW;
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

/// What an ID token says, where a claim that is neither an `Option` nor defaulted must be there.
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
    pub(crate) firebase: Option<FirebaseClaim>,
}

impl Claims {
    fn sign_in_provider(&self) -> Option<&str> {
        self.firebase.as_ref()?.sign_in_provider.as_deref()
    }
}

/// What Firebase adds.
#[derive(Deserialize)]
pub(crate) struct FirebaseClaim {
    pub(crate) sign_in_provider: Option<String>,
}

fn refuse(reason: &'static str) -> PortError<InvalidIdToken> {
    debug!(reason, "refused an ID token");
    PortError::Contract(InvalidIdToken)
}

fn subject<'de, D: Deserializer<'de>>(deserializer: D) -> Result<OidcSubject, D::Error> {
    OidcSubject::new(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
}
