//! [`Keys`], an issuer's published keys.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use jsonwebtoken::DecodingKey;
use serde::Deserialize;
use serde_json::Value;
use tokio::time::Instant;
use tracing::Instrument as _;
use uima_client_http_reqwest::HttpClient;
use uima_client_http_reqwest::reqwest::header::{AGE, CACHE_CONTROL, HeaderMap};
use uima_core::{Failure, FailureKind};

/// How long keys are kept when the answer doesn't say.
const DEFAULT_MAX_AGE: Duration = Duration::from_secs(5 * 60);
/// The longest keys are kept, whatever the answer says.
const LONGEST_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a fetch may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
/// How long after a failed fetch the next may start, unless its answer asks to wait
/// longer.
const FAILURE_BACKOFF: Duration = Duration::from_secs(5);
/// The longest a failed fetch's answer may hold the next back, whatever it asks.
const LONGEST_FAILURE_BACKOFF: Duration = Duration::from_secs(5 * 60);
/// How long after a fetch a key it didn't have may start another.
const UNKNOWN_KEY_BACKOFF: Duration = Duration::from_secs(60);

/// An issuer's published keys, fetched when needed and kept until they expire.
pub(crate) struct Keys {
    http: HttpClient,
    url: String,
    fetched: Mutex<Option<Fetched>>,
    /// Held while fetching, so one fetch runs at a time.
    ///
    /// It also keeps how the last fetch failed, if it did.
    fetching: tokio::sync::Mutex<Option<LastFailure>>,
}

impl Keys {
    pub(crate) fn new(http: HttpClient, url: String) -> Self {
        Self {
            http,
            url,
            fetched: Mutex::new(None),
            fetching: tokio::sync::Mutex::new(None),
        }
    }

    /// The key named `kid`, or `None` when the issuer has no such key.
    pub(crate) async fn get(self: &Arc<Self>, kid: String) -> Result<Option<DecodingKey>, Failure> {
        if let Found::Kept(key) = self.find(&kid) {
            return Ok(key);
        }

        // A task of its own, so a caller that goes away doesn't stop a fetch others wait for.
        let keys = self.clone();
        tokio::spawn(async move { keys.fetch_for(&kid).await }.in_current_span())
            .await
            .map_err(|error| Failure::new(FailureKind::Other, error))?
    }

    /// What the kept keys say of the key named `kid`.
    fn find(&self, kid: &str) -> Found {
        let fetched = self.fetched();
        let Some(fetched) = fetched.as_ref().filter(|fetched| !fetched.is_expired()) else {
            return Found::NeedsFetch;
        };
        match fetched.keys.get(kid) {
            Some(key) => Found::Kept(Some(key.clone())),
            None if fetched.at.elapsed() < UNKNOWN_KEY_BACKOFF => Found::Kept(None),
            None => Found::NeedsFetch,
        }
    }

    /// Fetches the keys and gives the one named `kid`, unless another fetch found it
    /// meanwhile.
    async fn fetch_for(&self, kid: &str) -> Result<Option<DecodingKey>, Failure> {
        let mut last_failure = self.fetching.lock().await;
        if let Found::Kept(key) = self.find(kid) {
            return Ok(key);
        }
        if let Some(last) = last_failure.as_ref()
            && last.at.elapsed() < last.backoff()
        {
            return Err(last.again());
        }

        match self.fetch().await {
            Ok(fetched) => {
                let key = fetched.keys.get(kid).cloned();
                *self.fetched() = Some(fetched);
                Ok(key)
            }
            Err(failure) => {
                let failure = unavailable(failure);
                *last_failure = Some(LastFailure {
                    at: Instant::now(),
                    kind: failure.kind(),
                    retry_after: failure.retry_after(),
                });
                Err(failure.context("failed to fetch the issuer's keys"))
            }
        }
    }

    async fn fetch(&self) -> Result<Fetched, Failure> {
        let request = self.http.get(&self.url).timeout(FETCH_TIMEOUT);
        let response = self.http.send("get_keys", request).await?;
        let max_age = max_age(response.headers());
        let body: KeysBody = response.json().await?;

        let keys: HashMap<_, _> = body.keys.into_iter().filter_map(parse_key).collect();
        if keys.is_empty() {
            let error = anyhow::anyhow!("the answer has no RS256 key");
            return Err(Failure::new(FailureKind::Unavailable, error));
        }
        Ok(Fetched {
            keys,
            at: Instant::now(),
            max_age,
        })
    }

    fn fetched(&self) -> MutexGuard<'_, Option<Fetched>> {
        self.fetched.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `failure` of a fetch, as [`FailureKind::Unavailable`] unless it timed out or was
/// rate limited.
///
/// Until the keys are fetched, the issuer can't serve the check, whatever it
/// answered.
fn unavailable(failure: Failure) -> Failure {
    match failure.kind() {
        FailureKind::Timeout | FailureKind::Unavailable | FailureKind::RateLimited => failure,
        _ => {
            let retry_after = failure.retry_after();
            Failure::new(FailureKind::Unavailable, failure).with_retry_after(retry_after)
        }
    }
}

/// How a fetch failed.
struct LastFailure {
    at: Instant,
    kind: FailureKind,
    retry_after: Option<Duration>,
}

impl LastFailure {
    /// How long after it the next fetch may start.
    fn backoff(&self) -> Duration {
        let asked = self
            .retry_after
            .unwrap_or_default()
            .min(LONGEST_FAILURE_BACKOFF);
        asked.max(FAILURE_BACKOFF)
    }

    /// The failure again, waiting what is left of its wait.
    fn again(&self) -> Failure {
        let error = anyhow::anyhow!("fetching the issuer's keys just failed");
        let left = self
            .retry_after
            .map(|wait| wait.saturating_sub(self.at.elapsed()));
        Failure::new(self.kind, error).with_retry_after(left.filter(|left| !left.is_zero()))
    }
}

/// What the kept keys say of a key.
enum Found {
    /// The key, or `None` when the issuer has no such key.
    Kept(Option<DecodingKey>),
    NeedsFetch,
}

struct Fetched {
    /// The keys by their `kid`.
    keys: HashMap<String, DecodingKey>,
    at: Instant,
    max_age: Duration,
}

impl Fetched {
    fn is_expired(&self) -> bool {
        self.at.elapsed() >= self.max_age
    }
}

/// How long an answer with `headers` may be kept, less how long a cache on the way
/// kept it.
fn max_age(headers: &HeaderMap) -> Duration {
    let max_age = cache_control_max_age(headers).unwrap_or(DEFAULT_MAX_AGE);
    let age = headers.get(AGE).and_then(|value| value.to_str().ok());
    let age = age.and_then(parse_seconds).unwrap_or_default();
    max_age.min(LONGEST_MAX_AGE).saturating_sub(age)
}

fn cache_control_max_age(headers: &HeaderMap) -> Option<Duration> {
    let (_, value) = headers
        .get_all(CACHE_CONTROL)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|directive| directive.trim().split_once('='))
        .find(|(name, _)| name.eq_ignore_ascii_case("max-age"))?;
    parse_seconds(value)
}

fn parse_seconds(text: &str) -> Option<Duration> {
    text.trim().parse().ok().map(Duration::from_secs)
}

#[derive(Deserialize)]
struct KeysBody {
    keys: Vec<Value>,
}

/// A key of `KeysBody` and its name, or `None` for one that doesn't sign with
/// RS256.
fn parse_key(key: Value) -> Option<(String, DecodingKey)> {
    #[derive(Deserialize)]
    struct Key {
        kid: String,
        kty: String,
        alg: Option<String>,
        n: String,
        e: String,
    }

    let key: Key = serde_json::from_value(key).ok()?;
    if key.kty != "RSA" || key.alg.is_some_and(|alg| alg != "RS256") {
        return None;
    }
    let decoding = DecodingKey::from_rsa_components(&key.n, &key.e).ok()?;
    Some((key.kid, decoding))
}
