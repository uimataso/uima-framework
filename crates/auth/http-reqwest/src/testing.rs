//! Test helpers.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use uima_client_http_reqwest::HttpClient;
use uima_time::jiff::Timestamp;

use crate::{FirebaseOidcVerifier, FirebaseProjectId};

pub(crate) const PROJECT: &str = "demo-project";
/// The time tokens from `claims` are valid at.
pub(crate) const NOW: i64 = 1_700_000_000;
/// When a token from `claims` was issued, in seconds after `NOW`.
pub(crate) const ISSUED: i64 = -60;
/// When a token from `claims` expires, in seconds after `NOW`.
pub(crate) const EXPIRES: i64 = 3600;

/// The time `seconds` after `NOW`.
pub(crate) fn at(seconds: i64) -> Timestamp {
    Timestamp::from_second(NOW + seconds).unwrap()
}

/// The claims of a token issued to amy a minute before `NOW`, expiring in an hour.
pub(crate) fn claims() -> Value {
    json!({
        "iss": format!("https://securetoken.google.com/{PROJECT}"),
        "aud": PROJECT,
        "sub": "amy",
        "iat": NOW + ISSUED,
        "auth_time": NOW + ISSUED,
        "exp": NOW + EXPIRES,
        "email": "amy@example.com",
        "email_verified": true,
        "name": "Amy",
        "firebase": { "sign_in_provider": "google.com" },
    })
}

/// A token with `claims`, signed with the key `a` and naming it.
pub(crate) fn token(claims: &Value) -> String {
    sign(claims, "a", Some("a"))
}

/// A token with `claims`, signed with the key `key` and naming the key `kid`.
pub(crate) fn sign(claims: &Value, key: &str, kid: Option<&str>) -> String {
    let pem: &[u8] = match key {
        "a" => include_bytes!("../testdata/test-only-a.pem"),
        "b" => include_bytes!("../testdata/test-only-b.pem"),
        _ => panic!("no test key {key}"),
    };
    let mut header = Header::new(Algorithm::RS256);
    header.kid = kid.map(str::to_owned);
    jsonwebtoken::encode(&header, claims, &EncodingKey::from_rsa_pem(pem).unwrap()).unwrap()
}

/// The key `name` as an issuer publishes it.
pub(crate) fn public_key(name: &str) -> Value {
    let key = match name {
        "a" => include_str!("../testdata/test-only-a.json"),
        "b" => include_str!("../testdata/test-only-b.json"),
        _ => panic!("no test key {name}"),
    };
    serde_json::from_str(key).unwrap()
}

/// An issuer publishing the key `a` on a local port, unless told otherwise.
pub(crate) struct TestIssuer {
    url: String,
    state: Arc<IssuerState>,
}

struct IssuerState {
    answer: Mutex<Answer>,
    fetches: Mutex<u32>,
    /// A permit for each answer, so a test can hold them back.
    permits: Semaphore,
}

#[derive(Clone)]
struct Answer {
    status: StatusCode,
    headers: Vec<(&'static str, &'static str)>,
    keys: Vec<Value>,
    /// A body that replaces the keys, such as one that isn't JSON.
    body: Option<&'static str>,
}

impl TestIssuer {
    /// Starts the issuer, which runs for the rest of the test.
    pub(crate) async fn start() -> Self {
        let state = Arc::new(IssuerState {
            answer: Mutex::new(Answer {
                status: StatusCode::OK,
                headers: vec![("cache-control", "public, max-age=3600, must-revalidate")],
                keys: vec![public_key("a")],
                body: None,
            }),
            fetches: Mutex::new(0),
            permits: Semaphore::new(1000),
        });

        let app = Router::new()
            .route("/keys", get(answer))
            .with_state(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/keys", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { url, state }
    }

    /// A verifier of this issuer's tokens, which has fetched nothing yet.
    pub(crate) fn verifier(&self) -> FirebaseOidcVerifier {
        FirebaseOidcVerifier::with_keys_url(
            HttpClient::new("firebase").unwrap(),
            &FirebaseProjectId::new(PROJECT).unwrap(),
            &self.url,
        )
    }

    /// How many times its keys were fetched.
    pub(crate) fn fetches(&self) -> u32 {
        *self.state.fetches.lock().unwrap()
    }

    pub(crate) fn publish(&self, keys: Vec<Value>) {
        self.state.answer.lock().unwrap().keys = keys;
    }

    pub(crate) fn answer_body(&self, body: &'static str) {
        self.state.answer.lock().unwrap().body = Some(body);
    }

    pub(crate) fn answer_with(&self, status: StatusCode) {
        self.state.answer.lock().unwrap().status = status;
    }

    pub(crate) fn set_headers(&self, headers: &[(&'static str, &'static str)]) {
        self.state.answer.lock().unwrap().headers = headers.to_vec();
    }

    /// Holds its answers back until `release`.
    pub(crate) fn hold(&self) {
        self.state.permits.forget_permits(1000);
    }

    pub(crate) fn release(&self) {
        self.state.permits.add_permits(1000);
    }
}

/// Answers a fetch of the keys, once a permit lets it.
async fn answer(State(state): State<Arc<IssuerState>>) -> Response {
    *state.fetches.lock().unwrap() += 1;
    state.permits.acquire().await.unwrap().forget();
    let answer = state.answer.lock().unwrap().clone();
    let body = answer
        .body
        .map_or_else(|| json!({ "keys": answer.keys }).to_string(), str::to_owned);
    let mut response = (answer.status, body).into_response();
    for (name, value) in answer.headers {
        response.headers_mut().insert(name, value.parse().unwrap());
    }
    response
}
