//! Tests of the extractor on a router whose state is generic over its context, as a
//! service's is.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, WWW_AUTHENTICATE};
use axum::http::{Request, StatusCode};
use axum::routing::get;
use axum::{RequestPartsExt as _, Router};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tower::ServiceExt as _;
use uima_auth::jwt::{AccessTokenKey as _, AccessTokenSecret, AccessTtl, Hs256AccessTokenKey};
use uima_port_macro::HasPort;
use uima_testing::{assert, check};
use uima_time::Clock as _;
use uima_time::testing::SimulatedClock;
use utoipa::OpenApi as _;

use super::*;

#[derive(Debug, Serialize, Deserialize)]
struct Access {
    role: String,
}

#[derive(Clone, HasPort)]
struct Ctx {
    #[has_port(AccessTokenKey)]
    key: Arc<Hs256AccessTokenKey>,
    #[has_port(Clock)]
    clock: SimulatedClock,
}

#[derive(Clone, HasPort)]
struct AppState<C> {
    #[has_port(AccessTokenKey, Clock)]
    ctx: C,
}

fn ctx() -> Ctx {
    let secret = AccessTokenSecret::new("test-only-secret-0123456789abcdef").unwrap();
    let key = Hs256AccessTokenKey::new(secret, "sowah", AccessTtl::from_secs(60 * 60));
    Ctx {
        key: Arc::new(key),
        clock: SimulatedClock::new(),
    }
}

fn router(ctx: Ctx) -> Router {
    Router::new()
        .route(
            "/role",
            get(|AccessToken(claims): AccessToken<Access>| async move {
                format!("{} {}", claims.subject, claims.payload.role)
            }),
        )
        .route(
            "/maybe",
            get(|token: Option<AccessToken<Access>>| async move {
                token.map_or("nobody".to_owned(), |AccessToken(claims)| claims.subject)
            }),
        )
        .with_state(AppState { ctx })
}

fn token(ctx: &Ctx) -> String {
    let access = Access {
        role: "member".to_owned(),
    };
    let issued = ctx.key.sign("amy", &access, ctx.clock.now()).unwrap();
    issued.token.expose().clone()
}

struct Answer {
    status: StatusCode,
    challenge: Option<String>,
    body: String,
}

impl Answer {
    fn error_code(&self) -> Option<String> {
        let body: Value = serde_json::from_str(&self.body).ok()?;
        body["error_code"].as_str().map(str::to_owned)
    }
}

async fn send(ctx: &Ctx, path: &str, authorization: Option<&str>) -> Answer {
    let mut request = Request::get(path);
    if let Some(authorization) = authorization {
        request = request.header(AUTHORIZATION, authorization);
    }
    let response = router(ctx.clone())
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let challenge = response.headers().get(WWW_AUTHENTICATE);
    let challenge = challenge.map(|value| value.to_str().unwrap().to_owned());
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    Answer {
        status,
        challenge,
        body: String::from_utf8(body.to_vec()).unwrap(),
    }
}

#[test]
fn bearer_takes_the_scheme_in_any_case_and_needs_a_token() {
    let headers = |value: &str| {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(AUTHORIZATION, value.parse().unwrap());
        headers
    };

    for value in ["Bearer abc", "bearer abc", "BEARER  abc"] {
        check!(bearer(&headers(value)) == Some("abc"), "{value}");
    }
    for value in ["Bearer", "Bearer ", "Basic abc", "abc"] {
        check!(bearer(&headers(value)).is_none(), "{value}");
    }
    check!(bearer(&axum::http::HeaderMap::new()).is_none());
}

#[tokio::test]
async fn gives_the_claims_of_a_bearer_token_whatever_the_schemes_case() {
    let ctx = ctx();
    let token = token(&ctx);

    for authorization in [
        format!("Bearer {token}"),
        format!("bearer {token}"),
        format!("BEARER  {token}"),
    ] {
        let answer = send(&ctx, "/role", Some(&authorization)).await;
        check!(answer.status == StatusCode::OK);
        check!(answer.body == "amy member");
    }
}

#[tokio::test]
async fn refuses_a_request_without_a_bearer_token_as_unauthorized() {
    let ctx = ctx();
    let token = token(&ctx);

    for authorization in [
        None,
        Some("Bearer".to_owned()),
        Some("Bearer ".to_owned()),
        Some(format!("Basic {token}")),
        Some(token),
    ] {
        let answer = send(&ctx, "/role", authorization.as_deref()).await;
        check!(answer.status == StatusCode::UNAUTHORIZED);
        check!(answer.error_code().as_deref() == Some("unauthorized"));
        check!(answer.challenge.as_deref() == Some("Bearer"));
    }
}

#[tokio::test]
async fn refuses_a_token_the_key_refuses_as_an_invalid_auth_token() {
    let ctx = ctx();
    let forged = format!("Bearer {}x", token(&ctx));
    let expired = format!("Bearer {}", token(&ctx));
    ctx.clock.advance(Duration::from_secs(60 * 60));

    for (authorization, message) in [
        (forged, "the token is invalid"),
        (expired, "the token has expired"),
    ] {
        let answer = send(&ctx, "/role", Some(&authorization)).await;
        check!(answer.status == StatusCode::UNAUTHORIZED);
        check!(answer.error_code().as_deref() == Some("invalid-auth-token"));
        check!(answer.body.contains(message));
        let challenge = answer.challenge.as_deref();
        check!(challenge == Some(r#"Bearer error="invalid_token""#));
    }
}

#[tokio::test]
async fn as_an_option_is_none_without_a_token_but_refuses_an_invalid_one() {
    let ctx = ctx();
    let token = token(&ctx);

    let answer = send(&ctx, "/maybe", Some(&format!("Bearer {token}"))).await;
    check!(answer.body == "amy");
    for authorization in [None, Some(format!("Basic {token}"))] {
        let answer = send(&ctx, "/maybe", authorization.as_deref()).await;
        check!(answer.status == StatusCode::OK);
        check!(answer.body == "nobody");
    }

    let answer = send(&ctx, "/maybe", Some(&format!("Bearer {token}x"))).await;
    check!(answer.error_code().as_deref() == Some("invalid-auth-token"));
}

/// An app's error, holding the framework's.
#[derive(Debug, thiserror::Error, uima_http_api::ApiError, uima_http_axum_api::IntoResponse)]
enum AppError {
    #[error(transparent)]
    #[api(transparent)]
    Framework(#[from] FrameworkError),
}

/// An app's extractor built on [`AccessToken`], refusing with the app's error.
struct Caller(String);

impl<S> FromRequestParts<S> for Caller
where
    S: HasAccessTokenKey + HasClock + Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let AccessToken(claims) = parts
            .extract_with_state::<AccessToken<Access>, _>(state)
            .await
            .map_err(FrameworkError::from)?;
        Ok(Self(claims.subject))
    }
}

#[tokio::test]
async fn an_apps_extractor_refuses_with_its_own_error_and_keeps_the_challenge() {
    let ctx = ctx();
    let router = Router::new()
        .route(
            "/caller",
            get(|Caller(subject): Caller| async move { subject }),
        )
        .with_state(AppState { ctx: ctx.clone() });

    let request = Request::get("/caller").body(Body::empty()).unwrap();
    let response = router.oneshot(request).await.unwrap();
    check!(response.status() == StatusCode::UNAUTHORIZED);
    let challenge = response.headers().get(WWW_AUTHENTICATE);
    check!(challenge.map(|value| value.to_str().unwrap()) == Some("Bearer"));
}

#[test]
fn adds_the_bearer_scheme_to_the_openapi_document() {
    #[derive(utoipa::OpenApi)]
    #[openapi(modifiers(&AccessTokenSecurity), security(("bearer_token" = [])))]
    struct ApiDoc;

    let doc = serde_json::to_value(ApiDoc::openapi()).unwrap();
    let scheme = &doc["components"]["securitySchemes"][BEARER_SCHEME];
    check!(scheme["type"] == "http");
    check!(scheme["scheme"] == "bearer");
    check!(scheme["bearerFormat"] == "JWT");
    assert!(let Some(security) = doc["security"].as_array());
    check!(security[0].get(BEARER_SCHEME).is_some());
}
