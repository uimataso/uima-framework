//! Takes the access token a request sends, for a JSON API on `uima-http-axum-api`.
//!
//! - A handler takes [`AccessToken`] for the claims of the request's token, or
//!   `Option<AccessToken>` when it also serves a request without one.
//! - [`AccessTokenSecurity`] adds the token's security scheme to the OpenAPI
//!   document.
//! - [`bearer`] gives the token a request sends without checking it.
//!
//! # Examples
//!
//! The state gives the [`AccessTokenKey`] and the [`Clock`] the token is checked
//! with, as a service's context does:
//!
//! ```
//! use std::sync::Arc;
//!
//! use axum::Router;
//! use axum::routing::get;
//! use uima_auth::jwt::{AccessTokenSecret, AccessTtl, HasAccessTokenKey, Hs256AccessTokenKey};
//! use uima_auth_axum_api::AccessToken;
//! use uima_port_macro::HasPort;
//! use uima_time::{HasClock, SystemClock};
//!
//! #[derive(serde::Deserialize)]
//! struct Access {
//!     role: String,
//! }
//!
//! #[derive(Clone, HasPort)]
//! struct Ctx {
//!     #[has_port(AccessTokenKey)]
//!     key: Arc<Hs256AccessTokenKey>,
//!     #[has_port(Clock)]
//!     clock: SystemClock,
//! }
//!
//! async fn whoami(AccessToken(claims): AccessToken<Access>) -> String {
//!     format!("{} is a {}", claims.subject, claims.payload.role)
//! }
//!
//! let secret = AccessTokenSecret::new("from-the-env-at-least-32-characters")?;
//! let key = Hs256AccessTokenKey::new(secret, "payment", AccessTtl::from_secs(60 * 60));
//! let ctx = Ctx { key: Arc::new(key), clock: SystemClock };
//! let router: Router = Router::new().route("/whoami", get(whoami)).with_state(ctx);
//! # Ok::<_, Box<dyn std::error::Error>>(())
//! ```
//!
//! A service that checks more, such as that the user still exists, takes
//! `AccessToken` in an extractor of its own.
//!
//! [`AccessTokenKey`]: uima_auth::jwt::AccessTokenKey
//! [`Clock`]: uima_time::Clock

#[cfg(test)]
mod tests;

use axum::extract::{FromRequestParts, OptionalFromRequestParts};
use axum::http::HeaderMap;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use serde::de::DeserializeOwned;
use uima_auth::jwt::{AccessTokenKey as _, Claims, HasAccessTokenKey};
use uima_http_api::FrameworkError;
use uima_http_axum_api::ApiRejection;
use uima_time::{Clock as _, HasClock};
use utoipa::Modify;
use utoipa::openapi::OpenApi;
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};

/// The name of the security scheme [`AccessTokenSecurity`] adds.
///
/// utoipa's attributes take only a literal, so a route names it as
/// `"bearer_token"`.
pub const BEARER_SCHEME: &str = "bearer_token";

/// The claims of the access token a request sends in an `Authorization: Bearer`
/// header, with the service's payload `P`.
///
/// Refuses a request without one with `unauthorized`, and one whose token the
/// state's [`AccessTokenKey`](uima_auth::jwt::AccessTokenKey) refuses with
/// `invalid-auth-token`. As an `Option`, it is `None` for a request without one.
///
/// # Panics
///
/// Extracting it panics when the state's clock's [`now`](uima_time::Clock::now)
/// panics.
#[derive(Debug)]
pub struct AccessToken<P>(pub Claims<P>);

impl<P, S> FromRequestParts<S> for AccessToken<P>
where
    P: DeserializeOwned,
    S: HasAccessTokenKey + HasClock + Send + Sync,
{
    type Rejection = ApiRejection;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let token = bearer(&parts.headers).ok_or(FrameworkError::Unauthorized)?;
        verify(token, state)
    }
}

impl<P, S> OptionalFromRequestParts<S> for AccessToken<P>
where
    P: DeserializeOwned,
    S: HasAccessTokenKey + HasClock + Send + Sync,
{
    type Rejection = ApiRejection;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &S,
    ) -> Result<Option<Self>, Self::Rejection> {
        bearer(&parts.headers)
            .map(|token| verify(token, state))
            .transpose()
    }
}

/// Adds the [`BEARER_SCHEME`] security scheme, a JWT in an `Authorization: Bearer`
/// header, as a `modifiers(&AccessTokenSecurity)` of the OpenAPI document.
#[derive(Debug, Clone, Copy, Default)]
pub struct AccessTokenSecurity;

impl Modify for AccessTokenSecurity {
    fn modify(&self, openapi: &mut OpenApi) {
        let scheme = HttpBuilder::new()
            .scheme(HttpAuthScheme::Bearer)
            .bearer_format("JWT")
            .build();
        openapi
            .components
            .get_or_insert_with(Default::default)
            .add_security_scheme(BEARER_SCHEME, SecurityScheme::Http(scheme));
    }
}

/// The token in the `Authorization: Bearer` header of `headers`, if they have one,
/// read as [`AccessToken`] reads it.
///
/// For telling who sent a request without letting it in, such as in a rate limit.
pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim_start();
    (scheme.eq_ignore_ascii_case("Bearer") && !token.is_empty()).then_some(token)
}

fn verify<P, S>(token: &str, state: &S) -> Result<AccessToken<P>, ApiRejection>
where
    P: DeserializeOwned,
    S: HasAccessTokenKey + HasClock,
{
    let now = state.clock().now();
    let claims = state
        .access_token_key()
        .verify(token, now)
        .map_err(|error| {
            let message = error.to_string();
            FrameworkError::InvalidAuthToken { message }
        })?;
    Ok(AccessToken(claims))
}
