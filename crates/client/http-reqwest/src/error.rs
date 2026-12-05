//! [`HttpError`], why a request didn't give an answer to use.

use std::error::Error;
use std::fmt;
use std::io::{self, ErrorKind};
use std::str::Utf8Error;
use std::time::Duration;

use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::{Response, StatusCode};
use serde::de::DeserializeOwned;
use uima_core::{Failure, FailureKind, PortError};

use crate::HttpResponse;
use crate::response::parse_json;

/// Why a request didn't give an answer to use.
///
/// It becomes a [`Failure`], or a [`PortError`] failed with one, with `?`. An adapter matches it
/// first for the answers its port's contract defines, such as a 404 for not found.
///
/// | Error                           | [`FailureKind`] |
/// | ------------------------------- | --------------- |
/// | timed out                       | `Timeout`       |
/// | no connection, or lost it       | `Unavailable`   |
/// | answered 502, 503 or 504        | `Unavailable`   |
/// | answered 409 or 412             | `Conflict`      |
/// | answered 429                    | `RateLimited`   |
/// | any other                       | `Other`         |
///
/// The failure of an answer keeps its `Retry-After`, as does that of its body that couldn't be
/// read, along with the answer's kind.
///
/// Its message, source and `Debug` never hold the URL or a body, which can carry secrets.
#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    /// No answer came, since the request was invalid, had no connection, timed out or lost its
    /// connection.
    #[error("failed to send the request")]
    Send(#[source] reqwest::Error),
    /// The answer wasn't a 2xx.
    #[error(transparent)]
    Response(ErrorResponse),
    /// The answer's body couldn't be read or parsed.
    #[error("failed to read the {}", .0.whose())]
    Body(#[source] BodyError),
}

impl HttpError {
    /// Whether the request surely didn't reach the other side, being invalid or having no
    /// connection, so sending it again can't do it twice.
    ///
    /// Any other error, such as a timeout, may come after the other side did the request.
    pub fn is_not_sent(&self) -> bool {
        match self {
            Self::Send(error) => error.is_builder() || error.is_connect(),
            Self::Response(_) | Self::Body(_) => false,
        }
    }

    pub(crate) fn from_send_error(error: reqwest::Error) -> Self {
        Self::Send(error.without_url())
    }

    pub(crate) fn from_response(response: Response) -> Self {
        Self::Response(ErrorResponse {
            response: Box::new(HttpResponse::new(response)),
            read: false,
        })
    }

    /// The answer's status, when one came.
    pub(crate) fn status(&self) -> Option<StatusCode> {
        match self {
            Self::Send(_) => None,
            Self::Response(answer) => Some(answer.status()),
            Self::Body(error) => error.answer.map(|answer| answer.status),
        }
    }

    fn failure_kind(&self) -> FailureKind {
        match self {
            Self::Send(error) if error.is_timeout() => FailureKind::Timeout,
            Self::Send(error) if error.is_connect() || is_lost(error) => FailureKind::Unavailable,
            Self::Send(_) => FailureKind::Other,
            Self::Response(answer) => status_kind(answer.status()),
            Self::Body(error) => match (&error.answer, &error.reason) {
                (Some(answer), _) => status_kind(answer.status),
                (None, BodyReason::Read(error)) if error.is_timeout() => FailureKind::Timeout,
                (None, BodyReason::Read(error)) if is_lost(error) => FailureKind::Unavailable,
                (None, _) => FailureKind::Other,
            },
        }
    }

    fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Send(_) => None,
            Self::Response(answer) => answer.retry_after(),
            Self::Body(error) => error.answer.as_ref()?.retry_after,
        }
    }
}

impl From<HttpError> for Failure {
    fn from(error: HttpError) -> Self {
        let retry_after = error.retry_after();
        Failure::new(error.failure_kind(), error).with_retry_after(retry_after)
    }
}

impl<E> From<HttpError> for PortError<E> {
    fn from(error: HttpError) -> Self {
        Self::Failed(error.into())
    }
}

impl From<ErrorResponse> for Failure {
    fn from(error: ErrorResponse) -> Self {
        HttpError::Response(error).into()
    }
}

impl<E> From<ErrorResponse> for PortError<E> {
    fn from(error: ErrorResponse) -> Self {
        HttpError::Response(error).into()
    }
}

/// An answer that wasn't a 2xx, with its body left to read.
///
/// ```
/// use uima_client_http_reqwest::reqwest::Url;
/// use uima_client_http_reqwest::{HttpClient, HttpError};
/// use uima_core::Failure;
///
/// #[derive(serde::Deserialize)]
/// struct Refusal {
///     code: String,
/// }
///
/// async fn charge(http: &HttpClient, url: Url) -> Result<(), Failure> {
///     match http.send("charge", http.post(url)).await {
///         Ok(_) => Ok(()),
///         Err(HttpError::Response(mut answer)) => {
///             // A body that can't be read still fails with the answer's kind.
///             let refusal: Refusal = answer.read_json().await?;
///             Err(Failure::from(answer).context(refusal.code))
///         }
///         Err(error) => Err(error.into()),
///     }
/// }
/// ```
///
/// One of its `read_` methods reads the body, and the answer stays, so an adapter reads why the
/// other side refused and still makes the error a [`Failure`] of its kind. A second read fails,
/// as does a body over [`MAX_BODY`](Self::MAX_BODY) bytes, since an error page can be of any size.
#[derive(thiserror::Error)]
#[error("the other side answered {}", self.status())]
pub struct ErrorResponse {
    // Boxed, so an `HttpError` stays small.
    response: Box<HttpResponse>,
    /// Whether a `read_` method read the body.
    read: bool,
}

impl ErrorResponse {
    /// The largest body the `read_` methods read.
    pub const MAX_BODY: usize = 64 * 1024;
    /// The longest wait [`retry_after`](Self::retry_after) gives; a longer one counts as none.
    pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

    /// The answer's status.
    pub fn status(&self) -> StatusCode {
        self.response.status()
    }

    /// The answer's headers.
    pub fn headers(&self) -> &HeaderMap {
        self.response.headers()
    }

    /// How long the answer's `Retry-After` asks to wait.
    ///
    /// `None` when it is missing, a date, or over [`MAX_RETRY_AFTER`](Self::MAX_RETRY_AFTER), which
    /// no peer means and a caller adding it to a time could overflow on.
    pub fn retry_after(&self) -> Option<Duration> {
        let value = self.headers().get(RETRY_AFTER)?.to_str().ok()?;
        let wait = Duration::from_secs(value.trim().parse().ok()?);
        (wait <= Self::MAX_RETRY_AFTER).then_some(wait)
    }

    /// The body, parsed as JSON.
    ///
    /// Fails with [`HttpError::Body`] when it can't be read or isn't `T`.
    pub async fn read_json<T: DeserializeOwned>(&mut self) -> Result<T, HttpError> {
        self.read_with(|body| parse_json(&body)).await
    }

    /// The body, as text.
    ///
    /// Fails with [`HttpError::Body`] when it can't be read or isn't UTF-8.
    pub async fn read_text(&mut self) -> Result<String, HttpError> {
        self.read_with(|body| {
            String::from_utf8(body).map_err(|error| BodyReason::NotUtf8(error.utf8_error()))
        })
        .await
    }

    /// The body.
    ///
    /// Fails with [`HttpError::Body`] when it can't be read.
    pub async fn read_bytes(&mut self) -> Result<Vec<u8>, HttpError> {
        self.read_with(Ok).await
    }

    /// The body, read once and up to `MAX_BODY`, then given to `parse`.
    async fn read_with<T>(
        &mut self,
        parse: impl FnOnce(Vec<u8>) -> Result<T, BodyReason>,
    ) -> Result<T, HttpError> {
        let answer = self.answer();
        let body = if self.read {
            Err(BodyReason::AlreadyRead)
        } else {
            self.read = true;
            self.response.read_capped(Self::MAX_BODY).await
        };
        body.and_then(parse)
            .map_err(|reason| BodyError::of_answer(reason, answer))
    }

    fn answer(&self) -> Answer {
        Answer {
            status: self.status(),
            retry_after: self.retry_after(),
        }
    }
}

/// Only the status, since the URL and headers can carry secrets.
impl fmt::Debug for ErrorResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ErrorResponse")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

/// Why an answer's body couldn't be read or parsed, telling where a parse failed but never what
/// the body holds.
#[derive(Debug)]
pub struct BodyError {
    reason: BodyReason,
    /// The answer that wasn't a 2xx, when the body was its.
    answer: Option<Answer>,
}

impl BodyError {
    /// Whose body it is, for [`HttpError::Body`]'s message.
    fn whose(&self) -> String {
        match &self.answer {
            Some(answer) => format!("{} answer's body", answer.status),
            None => "response body".to_owned(),
        }
    }

    fn of_answer(reason: BodyReason, answer: Answer) -> HttpError {
        HttpError::Body(Self {
            reason,
            answer: Some(answer),
        })
    }

    pub(crate) fn of_2xx(reason: BodyReason) -> HttpError {
        HttpError::Body(Self {
            reason,
            answer: None,
        })
    }
}

/// Only its reason, whose source is its own, so a chain of messages tells the reason once.
impl fmt::Display for BodyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.reason.fmt(f)
    }
}

impl Error for BodyError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.reason.source()
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum BodyReason {
    #[error("failed to read it")]
    Read(#[source] reqwest::Error),
    #[error("it is over {} bytes", ErrorResponse::MAX_BODY)]
    TooLarge,
    #[error("it was already read, or its read was cut short")]
    AlreadyRead,
    #[error("it isn't the expected JSON, {category} at line {line} column {column}")]
    NotJson {
        category: &'static str,
        line: usize,
        column: usize,
    },
    #[error("it isn't UTF-8")]
    NotUtf8(#[source] Utf8Error),
}

impl BodyReason {
    /// A body that couldn't be read, without the URL its error holds.
    pub(crate) fn from_read_error(error: reqwest::Error) -> Self {
        Self::Read(error.without_url())
    }
}

#[derive(Debug, Clone, Copy)]
struct Answer {
    status: StatusCode,
    retry_after: Option<Duration>,
}

/// Whether `error` lost its connection, closed or reset before the answer or its body ended.
fn is_lost(error: &reqwest::Error) -> bool {
    let mut source = error.source();
    while let Some(error) = source {
        if let Some(error) = error.downcast_ref::<hyper::Error>()
            && error.is_incomplete_message()
        {
            return true;
        }
        if let Some(error) = error.downcast_ref::<io::Error>()
            && matches!(
                error.kind(),
                ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof
            )
        {
            return true;
        }
        source = error.source();
    }
    false
}

/// The kind of failure an answer of `status` is.
fn status_kind(status: StatusCode) -> FailureKind {
    match status {
        StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED => FailureKind::Conflict,
        StatusCode::TOO_MANY_REQUESTS => FailureKind::RateLimited,
        StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE | StatusCode::GATEWAY_TIMEOUT => {
            FailureKind::Unavailable
        }
        _ => FailureKind::Other,
    }
}
