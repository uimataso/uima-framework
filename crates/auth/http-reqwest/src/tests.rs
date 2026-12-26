// Tests of the verifier, against an issuer on a local port or, when ignored,
// Google.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use serde_json::{Value, json};
use uima_auth::oidc::contract::expiry::{self, ExpiringProvider};
use uima_auth::oidc::contract::{self, IssuedIdToken, Provider};
use uima_auth::oidc::{
    HasOidcVerifier, InvalidIdToken, OidcIssuer, OidcSubject, OidcVerifier, SignInProvider,
    VerifiedUser,
};
use uima_client_http_reqwest::HttpClient;
use uima_core::{FailureKind, PortError};
use uima_testing::{assert, check};
use uima_time::jiff::Timestamp;

use crate::FirebaseOidcVerifier;
use crate::keys::Keys;
use crate::testing::{EXPIRES, ISSUED, PROJECT, TestIssuer, at, claims, public_key, sign, token};

#[tokio::test]
async fn passes_the_contract() {
    let issuer = TestIssuer::start().await;
    let firebase = async || Firebase {
        verifier: issuer.verifier(),
    };

    contract::run_all(firebase).await;
    expiry::run_all(firebase).await;
}

#[tokio::test]
async fn gives_the_user_a_token_was_issued_to() {
    let verifier = TestIssuer::start().await.verifier();

    assert!(let Ok(user) = verifier.verify(&token(&claims()), at(0)).await);
    check!(user.issuer.as_str() == format!("https://securetoken.google.com/{PROJECT}"));
    check!(user.subject.as_str() == "amy");
    check!(user.email.as_deref() == Some("amy@example.com"));
    check!(user.name.as_deref() == Some("Amy"));
    check!(user.provider == Some(SignInProvider::Google));
    // Its subject as the token has it, whitespace included.
    let spaced = user_of(&verifier, &with("sub", json!(" amy "))).await;
    check!(spaced.subject.as_str() == " amy ");

    for (name, provider) in [
        ("apple.com", SignInProvider::Apple),
        ("password", SignInProvider::Other("password".to_owned())),
    ] {
        let token = with("firebase", json!({ "sign_in_provider": name }));
        check!(user_of(&verifier, &token).await.provider == Some(provider));
    }
}

#[tokio::test]
async fn leaves_out_what_the_token_doesnt_say_or_the_user_hasnt_verified() {
    let verifier = TestIssuer::start().await.verifier();

    for unverified in [
        with("email_verified", json!(false)),
        without("email_verified"),
    ] {
        check!(user_of(&verifier, &unverified).await.email == None);
    }

    let mut bare = claims();
    for claim in ["email", "email_verified", "name", "firebase"] {
        bare.as_object_mut().unwrap().remove(claim);
    }
    let user = user_of(&verifier, &token(&bare)).await;
    check!((user.email, user.name, user.provider) == (None, None, None));
}

#[tokio::test]
async fn refuses_an_anonymous_user_without_fetching_the_keys() {
    let issuer = TestIssuer::start().await;
    let verifier = issuer.verifier();

    let anonymous = with("firebase", json!({ "sign_in_provider": "anonymous" }));
    check!(is_invalid(&verifier, &anonymous, at(0)).await);
    check!(issuer.fetches() == 0);
}

#[tokio::test]
async fn refuses_a_token_that_isnt_the_issuers_for_this_project() {
    let issuer = TestIssuer::start().await;
    let verifier = issuer.verifier();

    for bad in [
        String::new(),
        "not a token".to_owned(),
        with("iss", json!("https://securetoken.google.com/other")),
        with(
            "iss",
            json!(format!("https://securetoken.google.com/{PROJECT}-2")),
        ),
        with(
            "iss",
            json!(["https://securetoken.google.com/demo-project"]),
        ),
        with("aud", json!(format!("{PROJECT}-2"))),
        with("sub", json!("")),
        with("sub", json!("a".repeat(256))),
        without("iss"),
        without("aud"),
        without("sub"),
        without("exp"),
        without("iat"),
        without("auth_time"),
        sign(&claims(), "a", None),
        unsigned(),
        signed_with_public_key(),
    ] {
        check!(is_invalid(&verifier, &bad, at(0)).await, "{bad}");
    }
    check!(issuer.fetches() == 0, "none of them is worth a fetch");

    let good = token(&claims());
    let (message, signature) = good.rsplit_once('.').unwrap();
    let header = message.split('.').next().unwrap();
    let bobs = with("sub", json!("bob"));
    let other_claims = bobs.split('.').nth(1).unwrap();
    for forged in [
        sign(&claims(), "b", Some("a")),
        format!("{header}.{other_claims}.{signature}"),
        format!("{message}."),
    ] {
        check!(is_invalid(&verifier, &forged, at(0)).await, "{forged}");
    }
}

#[tokio::test]
async fn a_token_is_valid_for_its_time_give_or_take_a_minute() {
    let verifier = TestIssuer::start().await.verifier();
    let token = token(&claims());

    for (seconds, valid) in [
        // Issued a minute before 0, so a clock a minute behind reads -120.
        (-121, false),
        (-120, true),
        (3659, true),
        (3660, false),
    ] {
        check!(
            is_invalid(&verifier, &token, at(seconds)).await != valid,
            "{seconds}"
        );
    }

    for claim in ["iat", "auth_time"] {
        let from_the_future = with(claim, json!(at(61).as_second()));
        check!(
            is_invalid(&verifier, &from_the_future, at(0)).await,
            "{claim}"
        );
    }
}

#[tokio::test]
async fn refuses_a_token_checked_at_either_end_of_time() {
    let issuer = TestIssuer::start().await;
    let verifier = issuer.verifier();
    let token = token(&claims());

    for now in [Timestamp::MIN, Timestamp::MAX] {
        check!(is_invalid(&verifier, &token, now).await, "{now}");
    }
    check!(issuer.fetches() == 0);
}

#[tokio::test]
async fn fetches_the_keys_once_until_they_expire() {
    for (headers, kept_for) in [
        (vec![("cache-control", "public, max-age=3600")], 3600),
        (
            vec![("cache-control", "max-age=3600"), ("age", "600")],
            3000,
        ),
        (vec![], 300),
        (vec![("cache-control", "no-transform, max-age=x")], 300),
        (vec![("cache-control", "max-age=999999999999999")], 86400),
    ] {
        let issuer = TestIssuer::start().await;
        issuer.set_headers(&headers);
        let verifier = issuer.verifier();
        check!(issuer.fetches() == 0);

        user_of(&verifier, &token(&claims())).await;
        advance(kept_for - 60).await;
        user_of(&verifier.clone(), &token(&claims())).await;
        check!(issuer.fetches() == 1, "{headers:?}");
        advance(60).await;
        user_of(&verifier, &token(&claims())).await;
        check!(issuer.fetches() == 2, "{headers:?}");
    }
}

#[tokio::test]
async fn fetches_again_for_an_unknown_key_at_most_once_a_minute() {
    let issuer = TestIssuer::start().await;
    let verifier = issuer.verifier();
    user_of(&verifier, &token(&claims())).await;

    issuer.publish(vec![public_key("a"), public_key("b")]);
    let rotated = sign(&claims(), "b", Some("b"));
    advance(50).await;
    check!(is_invalid(&verifier, &rotated, at(0)).await);
    check!(issuer.fetches() == 1);

    advance(10).await;
    user_of(&verifier, &rotated).await;
    check!(issuer.fetches() == 2);

    let unknown = sign(&claims(), "a", Some("unknown"));
    check!(is_invalid(&verifier, &unknown, at(0)).await);
    check!(issuer.fetches() == 2);
}

#[tokio::test]
async fn fails_when_the_keys_cant_be_fetched_and_tries_again_after_5_seconds() {
    let issuer = TestIssuer::start().await;
    let verifier = issuer.verifier();
    let token = token(&claims());

    issuer.answer_with(StatusCode::SERVICE_UNAVAILABLE);
    check!(failure(&verifier, &token).await == FailureKind::Unavailable);
    advance(3).await;
    check!(failure(&verifier, &token).await == FailureKind::Unavailable);
    check!(issuer.fetches() == 1);

    issuer.answer_with(StatusCode::OK);
    advance(2).await;
    user_of(&verifier, &token).await;

    // Expired keys are never used.
    issuer.answer_with(StatusCode::SERVICE_UNAVAILABLE);
    advance(3600).await;
    check!(failure(&verifier, &token).await == FailureKind::Unavailable);
}

#[tokio::test]
async fn fails_as_unavailable_whatever_the_keys_answer() {
    for status in [
        StatusCode::INTERNAL_SERVER_ERROR,
        StatusCode::NOT_FOUND,
        StatusCode::FORBIDDEN,
        StatusCode::CONFLICT,
    ] {
        let issuer = TestIssuer::start().await;
        issuer.answer_with(status);
        let kind = failure(&issuer.verifier(), &token(&claims())).await;
        check!(kind == FailureKind::Unavailable, "{status}");
    }
}

#[tokio::test]
async fn fails_as_unavailable_when_the_keys_answer_cant_be_read() {
    for body in ["not json", r#"{"no_keys": []}"#] {
        let issuer = TestIssuer::start().await;
        issuer.answer_body(body);
        check!(
            failure(&issuer.verifier(), &token(&claims())).await == FailureKind::Unavailable,
            "{body}"
        );
    }
}

#[tokio::test]
async fn waits_as_long_as_the_keys_answer_asks_before_fetching_again() {
    let issuer = TestIssuer::start().await;
    let verifier = issuer.verifier();
    let token = token(&claims());
    issuer.answer_with(StatusCode::TOO_MANY_REQUESTS);
    issuer.set_headers(&[("retry-after", "60")]);
    check!(failure(&verifier, &token).await == FailureKind::RateLimited);

    issuer.answer_with(StatusCode::OK);
    advance(30).await;
    check!(failure(&verifier, &token).await == FailureKind::RateLimited);
    check!(issuer.fetches() == 1);

    advance(30).await;
    user_of(&verifier, &token).await;
    check!(issuer.fetches() == 2);
}

#[tokio::test]
async fn fetches_again_after_5_minutes_whatever_the_keys_answer_asks() {
    let issuer = TestIssuer::start().await;
    let verifier = issuer.verifier();
    let token = token(&claims());
    issuer.answer_with(StatusCode::TOO_MANY_REQUESTS);
    issuer.set_headers(&[("retry-after", "3600")]);
    check!(failure(&verifier, &token).await == FailureKind::RateLimited);

    issuer.answer_with(StatusCode::OK);
    advance(300).await;
    user_of(&verifier, &token).await;
    check!(issuer.fetches() == 2);
}

#[tokio::test]
async fn keeps_how_long_the_keys_answer_asks_to_wait() {
    for (status, kind) in [
        (StatusCode::TOO_MANY_REQUESTS, FailureKind::RateLimited),
        (StatusCode::INTERNAL_SERVER_ERROR, FailureKind::Unavailable),
    ] {
        let issuer = TestIssuer::start().await;
        issuer.answer_with(status);
        issuer.set_headers(&[("retry-after", "9")]);
        let verified = issuer.verifier().verify(&token(&claims()), at(0)).await;
        assert!(let Err(PortError::Failed(failure)) = verified, "{status}");
        check!(failure.kind() == kind, "{status}");
        check!(
            failure.retry_after() == Some(Duration::from_secs(9)),
            "{status}"
        );
    }
}

#[tokio::test]
async fn fails_as_the_last_fetch_did_until_it_tries_again() {
    let issuer = TestIssuer::start().await;
    let verifier = issuer.verifier();
    let token = token(&claims());
    issuer.answer_with(StatusCode::TOO_MANY_REQUESTS);
    issuer.set_headers(&[("retry-after", "9")]);
    let verify = async || {
        assert!(let Err(PortError::Failed(failure)) = verifier.verify(&token, at(0)).await);
        (failure.kind(), failure.retry_after())
    };

    check!(verify().await == (FailureKind::RateLimited, Some(Duration::from_secs(9))));
    advance(3).await;
    let (kind, left) = verify().await;
    check!(kind == FailureKind::RateLimited);
    // The real clock runs on too.
    check!(
        left.is_some_and(|left| left > Duration::from_secs(5) && left <= Duration::from_secs(6)),
        "{left:?}"
    );
    check!(issuer.fetches() == 1);
}

#[tokio::test]
async fn takes_only_the_keys_it_can_use() {
    let issuer = TestIssuer::start().await;
    let key = |field: &str, value: &str| {
        let mut key = public_key("a");
        key[field] = json!(value);
        key
    };

    let unusable = vec![key("kty", "EC"), key("alg", "RS512"), json!({ "kid": "a" })];
    issuer.publish(unusable.clone());
    check!(failure(&issuer.verifier(), &token(&claims())).await == FailureKind::Unavailable);

    let mut some = unusable;
    some.push(public_key("a"));
    issuer.publish(some);
    user_of(&issuer.verifier(), &token(&claims())).await;
}

#[tokio::test]
async fn sign_ins_at_once_share_a_fetch_that_outlives_the_first() {
    let issuer = TestIssuer::start().await;
    let verifier = issuer.verifier();
    let token = token(&claims());

    issuer.hold();
    let first = verifier.verify(&token, at(0));
    check!(
        tokio::time::timeout(Duration::from_millis(200), first)
            .await
            .is_err()
    );
    check!(issuer.fetches() == 1);

    let second = verifier.verify(&token, at(0));
    let third = verifier.verify(&token, at(0));
    let release = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        issuer.release();
    };
    let (second, third, ()) = tokio::join!(second, third, release);
    check!(second.is_ok() && third.is_ok());
    check!(issuer.fetches() == 1);
}

#[tokio::test]
#[ignore = "fetches from Google"]
async fn fetches_googles_keys() {
    let http = HttpClient::new("firebase").unwrap();
    let keys = Arc::new(Keys::new(http, FirebaseOidcVerifier::KEYS_URL.to_owned()));

    // Fails unless the answer has an RS256 key.
    check!(let Ok(None) = keys.get("no-such-key".to_owned()).await);
}

async fn user_of(verifier: &FirebaseOidcVerifier, token: &str) -> VerifiedUser {
    assert!(let Ok(user) = verifier.verify(token, at(0)).await);
    user
}

async fn is_invalid(verifier: &FirebaseOidcVerifier, token: &str, now: Timestamp) -> bool {
    match verifier.verify(token, now).await {
        Ok(_) => false,
        Err(PortError::Contract(InvalidIdToken)) => true,
        Err(PortError::Failed(failure)) => panic!("failed to verify: {failure:?}"),
    }
}

async fn failure(verifier: &FirebaseOidcVerifier, token: &str) -> FailureKind {
    assert!(let Err(PortError::Failed(failure)) = verifier.verify(token, at(0)).await);
    failure.kind()
}

/// A verifier beside the tokens of its issuer.
#[derive(uima_port_macro::HasPort)]
struct Firebase {
    #[has_port(OidcVerifier)]
    verifier: FirebaseOidcVerifier,
}

impl Provider for Firebase {
    fn now(&self) -> Timestamp {
        at(0)
    }

    fn issued(&self) -> IssuedIdToken {
        IssuedIdToken {
            token: token(&claims()),
            user: VerifiedUser {
                issuer: OidcIssuer::new(format!("https://securetoken.google.com/{PROJECT}"))
                    .unwrap(),
                subject: OidcSubject::new("amy").unwrap(),
                email: Some("amy@example.com".to_owned()),
                name: Some("Amy".to_owned()),
                provider: Some(SignInProvider::Google),
            },
        }
    }

    fn issued_again(&self) -> String {
        with("iat", json!(at(-30).as_second()))
    }

    fn issued_to_another_user(&self) -> String {
        with("sub", json!("bob"))
    }

    fn with_an_unverified_email(&self) -> String {
        with("email_verified", json!(false))
    }

    /// A token whose audience alone is another project's, one whose id starts with this
    /// one's, so neither the issuer nor a prefix of the audience gives it away.
    fn for_another_service(&self) -> String {
        with("aud", json!(format!("{PROJECT}-2")))
    }

    fn forged(&self) -> String {
        sign(&claims(), "b", Some("a"))
    }
}

impl ExpiringProvider for Firebase {
    fn issued_at(&self) -> Timestamp {
        at(ISSUED)
    }

    fn expires_at(&self) -> Timestamp {
        at(EXPIRES)
    }
}

/// Moves tokio's clock on by `seconds`.
///
/// The clock is paused only here, since a paused one jumps to a request's timeout
/// while the test waits for its answer.
async fn advance(seconds: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

/// A token with the claim `name` set to `value`.
fn with(name: &str, value: Value) -> String {
    let mut claims = claims();
    claims[name] = value;
    token(&claims)
}

/// A token without the claim `name`.
fn without(name: &str) -> String {
    let mut claims = claims();
    claims.as_object_mut().unwrap().remove(name);
    token(&claims)
}

/// A token whose header says it isn't signed, as the emulator's.
fn unsigned() -> String {
    let token = token(&claims());
    let claims = token.split('.').nth(1).unwrap();
    // {"alg":"none","typ":"JWT"}
    format!("eyJhbGciOiJub25lIiwidHlwIjoiSldUIn0.{claims}.")
}

/// A token signed with HS256, taking the public key as its secret.
fn signed_with_public_key() -> String {
    use jsonwebtoken::{Algorithm, EncodingKey, Header};

    let mut header = Header::new(Algorithm::HS256);
    header.kid = Some("a".to_owned());
    let secret = public_key("a")["n"].as_str().unwrap().to_owned();
    let key = EncodingKey::from_secret(secret.as_bytes()).unwrap();
    jsonwebtoken::encode(&header, &claims(), &key).unwrap()
}

#[tokio::test]
async fn shows_the_project_it_verifies_for_in_debug() {
    let verifier = TestIssuer::start().await.verifier();

    check!(format!("{verifier:?}").contains(PROJECT));
}
