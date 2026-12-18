//! [`HttpClient`], which sends each request with a log and metrics.

use std::error::Error;
use std::fmt;
use std::time::Duration;

use reqwest::redirect::Policy;
use reqwest::{IntoUrl, Method, Request, RequestBuilder, StatusCode};
use tokio::time::Instant;
use tracing::debug;
use uima_metrics::{Counter, Histogram, LabelValue, SharedString, metrics};

use crate::{HttpError, HttpResponse};

/// A client for one other system, its peer, such as a payment provider's API.
///
/// It keeps a pool of connections, so a service builds one for each peer and shares
/// it, cloned.
#[derive(Clone)]
pub struct HttpClient {
    inner: reqwest::Client,
    peer: &'static str,
}

impl HttpClient {
    /// How long [`builder`](Self::builder) waits for a connection.
    pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
    /// How long [`builder`](Self::builder) waits for a request, from sending it to
    /// reading the last of its answer's body.
    pub const TIMEOUT: Duration = Duration::from_secs(10);

    /// A client for `peer`, built from [`builder`](Self::builder).
    ///
    /// `peer` names the other system as the `peer` field in the log and label in the
    /// metrics, so it is short, never empty, and the same for every client to that
    /// system, such as `payment`.
    ///
    /// # Errors
    ///
    /// Fails with a [`reqwest::Error`] when the TLS backend can't start.
    pub fn new(peer: &'static str) -> Result<Self, reqwest::Error> {
        Ok(Self::with_client(peer, Self::builder().build()?))
    }

    /// A client for `peer`, as [`new`](Self::new), sending through `client`.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use uima_client_http_reqwest::HttpClient;
    ///
    /// // A slower peer, with a longer timeout.
    /// let client = HttpClient::builder().timeout(Duration::from_secs(30)).build()?;
    /// let reports = HttpClient::with_client("reports", client);
    ///
    /// // Two peers on one host, sharing its connections.
    /// let client = HttpClient::builder().build()?;
    /// let payment = HttpClient::with_client("payment", client.clone());
    /// let refund = HttpClient::with_client("refund", client);
    /// # Ok::<_, uima_client_http_reqwest::reqwest::Error>(())
    /// ```
    ///
    /// It suits a peer that needs other timeouts or settings, or sharing `client` with
    /// other peers, which share its connections only when on the same host, as reqwest
    /// keeps a pool for each host.
    ///
    /// `client`'s default headers, such as a token, go with every request to whatever
    /// host its URL names, so an adapter builds each URL from its peer's. A `client`
    /// not built from [`builder`](Self::builder) follows redirects and has no timeout,
    /// as reqwest by default, so a peer that stops answering holds a request, or the
    /// read of its body, for good.
    pub fn with_client(peer: &'static str, client: reqwest::Client) -> Self {
        Self {
            inner: client,
            peer,
        }
    }

    /// A reqwest builder with [`CONNECT_TIMEOUT`](Self::CONNECT_TIMEOUT),
    /// [`TIMEOUT`](Self::TIMEOUT), TLS by rustls, and no redirects followed, and
    /// reqwest's defaults otherwise.
    ///
    /// A redirect is an answer like any other that isn't a 2xx, since following one
    /// would send the request's body and headers on to where the answer says, maybe
    /// another host, and a request that fails there may have been done here.
    pub fn builder() -> reqwest::ClientBuilder {
        reqwest::Client::builder()
            .connect_timeout(Self::CONNECT_TIMEOUT)
            .timeout(Self::TIMEOUT)
            .tls_backend_rustls()
            .redirect(Policy::none())
    }

    /// Starts a `GET` request to `url`, to [`send`](Self::send).
    pub fn get(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::GET, url)
    }

    /// Starts a `POST` request to `url`, to [`send`](Self::send).
    pub fn post(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::POST, url)
    }

    /// Starts a `PUT` request to `url`, to [`send`](Self::send).
    pub fn put(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::PUT, url)
    }

    /// Starts a `PATCH` request to `url`, to [`send`](Self::send).
    pub fn patch(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::PATCH, url)
    }

    /// Starts a `DELETE` request to `url`, to [`send`](Self::send).
    pub fn delete(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::DELETE, url)
    }

    /// Starts a request with `method` to `url`, to [`send`](Self::send).
    pub fn request(&self, method: Method, url: impl IntoUrl) -> RequestBuilder {
        self.inner.request(method, url)
    }

    /// Sends `request` and gives its answer when it is a 2xx, with its body left to
    /// read.
    ///
    /// `operation` names what the request does as the `operation` field in the log and
    /// label in the metrics, so it is short, never empty, and the same each time this
    /// request is sent, such as `refund`.
    ///
    /// The request goes through this client, even one started on another, with the
    /// client's timeouts unless the request sets its own `timeout`. Each is counted in
    /// the [`HttpClientMetrics`] and logged in one `DEBUG` event, with its peer,
    /// operation, method, host, the answer's status, how long it took and how it ended.
    /// So is one that fails before it is sent, without its method and host when it
    /// can't be built, and one whose future the caller drops after polling it.
    ///
    /// # Errors
    ///
    /// Fails with [`HttpError::Send`] when no answer comes, and [`HttpError::Response`]
    /// when it is not a 2xx.
    pub async fn send(
        &self,
        operation: &'static str,
        request: RequestBuilder,
    ) -> Result<HttpResponse, HttpError> {
        let mut record = Record::start(self.peer, operation);
        let result = match request.build() {
            Ok(request) => {
                record.request(&request);
                self.inner
                    .execute(request)
                    .await
                    .map_err(HttpError::from_send_error)
            }
            Err(error) => Err(HttpError::from_send_error(error)),
        };
        let result = result.and_then(|response| {
            if response.status().is_success() {
                Ok(HttpResponse::new(response))
            } else {
                Err(HttpError::from_response(response))
            }
        });
        record.end(&result);
        result
    }
}

/// Shows only the peer, since the reqwest client's default headers can carry
/// secrets.
impl fmt::Debug for HttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpClient")
            .field("peer", &self.peer)
            .finish_non_exhaustive()
    }
}

/// The metrics of each request an [`HttpClient`] sends, with the client's peer as
/// their `peer` label and the request's operation as `operation`.
#[metrics(labels(peer: &str, operation: &str))]
pub struct HttpClientMetrics {
    /// Requests sent, by how each ended and the answer's status, or `none` when no
    /// answer came.
    ///
    /// They end as success (a 2xx answer), client error (any other answer below 500),
    /// server error (500 and above), timeout, unreachable, cancelled (dropped by the
    /// caller before it ended) or failed. A request ends with its answer's headers, so
    /// how reading the body goes doesn't change it, and one whose 2xx body tells of an
    /// error, as some APIs answer, counts as a success; its adapter logs that error.
    #[metric(
        name = "http_client_requests_total",
        labels(outcome: Outcome, status: StatusLabel)
    )]
    requests: Counter,

    /// How long each request took, until its answer's headers came or it ended without
    /// one.
    #[metric(
        name = "http_client_request_duration_seconds",
        buckets = [0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0]
    )]
    duration: Histogram,
}

/// How a request ended.
#[derive(LabelValue)]
enum Outcome {
    Success,
    ClientError,
    ServerError,
    Timeout,
    /// No connection to the other side.
    Unreachable,
    /// The caller dropped it before it ended.
    Cancelled,
    Failed,
}

impl Outcome {
    /// How a request that failed with `error` ended.
    fn of(error: &HttpError) -> Self {
        match error {
            HttpError::Response(answer) if answer.status().as_u16() >= 500 => Self::ServerError,
            HttpError::Response(_) => Self::ClientError,
            HttpError::Send(error) if error.is_timeout() => Self::Timeout,
            HttpError::Send(error) if error.is_connect() => Self::Unreachable,
            HttpError::Send(_) | HttpError::Body(_) => Self::Failed,
        }
    }
}

/// An answer's status as a label, `none` when no answer came.
struct StatusLabel(Option<StatusCode>);

impl LabelValue for StatusLabel {
    fn label_value(&self) -> SharedString {
        match self.0 {
            Some(status) => status.as_u16().label_value(),
            None => SharedString::const_str("none"),
        }
    }
}

/// Logs and counts one request when it ends, or as cancelled when dropped before.
struct Record {
    peer: &'static str,
    operation: &'static str,
    method: Option<Method>,
    host: Option<String>,
    started: Instant,
    ended: bool,
}

impl Record {
    fn start(peer: &'static str, operation: &'static str) -> Self {
        Self {
            peer,
            operation,
            method: None,
            host: None,
            started: Instant::now(),
            ended: false,
        }
    }

    /// Keeps what the log tells of `request`, once it is built.
    fn request(&mut self, request: &Request) {
        self.method = Some(request.method().clone());
        self.host = request.url().host_str().map(str::to_owned);
    }

    fn end(mut self, result: &Result<HttpResponse, HttpError>) {
        self.ended = true;
        let (outcome, status) = match result {
            Ok(response) => (Outcome::Success, Some(response.status())),
            Err(error @ HttpError::Response(answer)) => (Outcome::of(error), Some(answer.status())),
            Err(error) => (Outcome::of(error), None),
        };
        self.write(outcome, status, result.as_ref().err());
    }

    fn write(&self, outcome: Outcome, status: Option<StatusCode>, error: Option<&HttpError>) {
        let elapsed = self.started.elapsed();
        let peer = self.peer;
        let operation = self.operation;
        let method = self.method.as_ref().map(Method::as_str);
        let host = self.host.as_deref();
        let label = outcome.label_value();
        let status_code = status.map(|status| status.as_u16());
        let outcome_label = &*label;
        match (&outcome, error) {
            (Outcome::Cancelled, _) => debug!(
                peer,
                operation,
                method,
                host,
                ?elapsed,
                outcome = outcome_label,
                "the request was cancelled"
            ),
            (_, None) => debug!(
                peer,
                operation,
                method,
                host,
                status = status_code,
                ?elapsed,
                outcome = outcome_label,
                "sent the request"
            ),
            (_, Some(error)) => debug!(
                peer,
                operation,
                method,
                host,
                status = status_code,
                ?elapsed,
                outcome = outcome_label,
                error = error as &(dyn Error + 'static),
                "the request failed"
            ),
        }

        let metrics = HttpClientMetrics::with(peer, operation);
        metrics.duration().record(elapsed);
        metrics.requests(outcome, StatusLabel(status)).increment(1);
    }
}

impl Drop for Record {
    fn drop(&mut self) {
        if !self.ended {
            self.write(Outcome::Cancelled, None, None);
        }
    }
}
