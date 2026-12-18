//! A JSON API on axum, answering its errors with the body of `uima-http-api`.
//!
//! - An app's error derives [`IntoResponse`](macro@IntoResponse) beside `ApiError`,
//!   so a handler returns it.
//! - [`ApiJson`], [`ApiQuery`] and [`ApiPath`] take the place of axum's, so a
//!   request they refuse answers one of `FrameworkError`'s codes. Any other
//!   extractor refuses with axum's own text.
//! - [`with_fallbacks`] answers a path or method no route takes.
//!
//! # Examples
//!
//! ```
//! use axum::Router;
//! use axum::routing::post;
//! use uima_http_api::{ApiError, FrameworkError};
//! use uima_http_axum_api::{ApiJson, IntoResponse, with_fallbacks};
//!
//! #[derive(Debug, thiserror::Error, ApiError, IntoResponse)]
//! enum AppError {
//!     #[error("Name taken")]
//!     #[api(status = 409)]
//!     NameTaken,
//!
//!     #[error(transparent)]
//!     #[api(transparent)]
//!     Framework(#[from] FrameworkError),
//! }
//!
//! #[derive(serde::Deserialize, serde::Serialize)]
//! struct User {
//!     name: String,
//! }
//!
//! async fn create(ApiJson(user): ApiJson<User>) -> Result<ApiJson<User>, AppError> {
//!     if user.name == "root" {
//!         return Err(AppError::NameTaken);
//!     }
//!     Ok(ApiJson(user))
//! }
//!
//! let router: Router = with_fallbacks(Router::new().route("/users", post(create)));
//! ```
//!
//! # Clippy
//!
//! A request that axum's own [`Json`](axum::Json), [`Query`](axum::extract::Query)
//! or [`Path`](axum::extract::Path) refuses answers with axum's text, not the error
//! body. So a project that uses this crate bans them in its `clippy.toml`, as
//! U-CLIPPY-TOML in the framework's rules asks:
//!
//! ```toml
//! disallowed-types = [
//!   { path = "axum::Json", reason = "U-CLIPPY-TOML: use uima_http_axum_api::ApiJson" },
//!   { path = "axum::extract::Query", reason = "U-CLIPPY-TOML: use uima_http_axum_api::ApiQuery" },
//!   { path = "axum::extract::Path", reason = "U-CLIPPY-TOML: use uima_http_axum_api::ApiPath" },
//! ]
//! ```

mod extract;

#[cfg(test)]
mod tests;

#[doc(hidden)]
pub mod __private {
    pub use axum;
    pub use uima_http_api::ApiError;
}

use std::fmt;

use axum::http::HeaderValue;
use axum::http::header::WWW_AUTHENTICATE;
use axum::response::{IntoResponse as _, Response};
use axum::routing::Router;
use uima_http_api::{ApiError, ErrorResponse, FrameworkError};
use uima_http_axum::{ErrorCode, LoggedError};

pub use extract::{ApiJson, ApiPath, ApiQuery, ApiRejection};
pub use uima_http_axum_api_macro::IntoResponse;

/// Builds the response to `error`, with its status, its [`ErrorResponse`] and its
/// [`ErrorCode`].
///
/// A 5xx response also carries the error's `{:?}` as a [`LoggedError`], for
/// `uima_http_axum::Trace` to log. An `unauthorized` or `invalid-auth-token` one
/// has the `www-authenticate` header RFC 6750 asks for.
///
/// [`IntoResponse`](macro@IntoResponse) derives an `IntoResponse` that calls it.
///
/// # Panics
///
/// When `error`'s `data` panics, as the derived one does in a build with
/// `debug_assertions` for a field that fails to serialize.
pub fn error_response(error: &(impl ApiError + fmt::Debug + ?Sized)) -> Response {
    let status = error.status();
    let mut response = (status, axum::Json(ErrorResponse::new(error))).into_response();
    response
        .extensions_mut()
        .insert(ErrorCode::new(error.error_code()));
    if status.is_server_error() {
        response.extensions_mut().insert(LoggedError::new(error));
    }
    if let Some(challenge) = challenge(error.error_code()) {
        let challenge = HeaderValue::from_static(challenge);
        response.headers_mut().insert(WWW_AUTHENTICATE, challenge);
    }
    response
}

/// `router` with a path it has no route for answering `not-found`, and a method its
/// path doesn't take answering `method-not-allowed`.
///
/// Call it on the outermost router, once every route is added. `method-not-allowed`
/// covers only the routes already there, so a route added later, or one of a router
/// that this one is merged into, answers axum's empty 405. A router that nests this
/// one answers its own unknown paths with axum's empty 404.
pub fn with_fallbacks<S>(router: Router<S>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    router
        .fallback(|| async { ApiRejection(FrameworkError::NotFound) })
        .method_not_allowed_fallback(|| async { ApiRejection(FrameworkError::MethodNotAllowed) })
}

/// The `www-authenticate` of an error with `code`, if it asks for an access token.
fn challenge(code: &str) -> Option<&'static str> {
    match code {
        "unauthorized" => Some("Bearer"),
        "invalid-auth-token" => Some(r#"Bearer error="invalid_token""#),
        _ => None,
    }
}
