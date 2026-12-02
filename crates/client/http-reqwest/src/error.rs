//! [`HttpError`], why a request didn't give an answer to use, and [`ResponseExt`], which reads a
//! body into one.

use std::error::Error;
use std::fmt;
use std::str::Utf8Error;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::{Response, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::error::Category;
use uima_core::{Failure, FailureKind, PortError};

/// Why a request didn't give an answer to use.
///
/// It becomes a [`Failure`], or a [`PortError`] failed with one, with `?`. An adapter matches it
/// first for the answers its port's contract defines, such as a 404 for not found.
///
/// | Error                           | [`FailureKind`] |
/// | ------------------------------- | --------------- |
/// | timed out                       | `Timeout`       |
/// | no connection                   | `Unavailable`   |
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
    Status(StatusError),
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
            Self::Status(_) | Self::Body(_) => false,
        }
    }

    pub(crate) fn send(error: reqwest::Error) -> Self {
        Self::Send(error.without_url())
    }

    pub(crate) fn status(response: Response) -> Self {
        Self::Status(StatusError {
            answered: Box::new(Answered {
                response,
                body: None,
            }),
        })
    }

    fn failure_kind(&self) -> FailureKind {
        match self {
            Self::Send(error) if error.is_timeout() => FailureKind::Timeout,
            Self::Send(error) if error.is_connect() => FailureKind::Unavailable,
            Self::Send(_) => FailureKind::Other,
            Self::Status(answer) => status_kind(answer.status()),
            Self::Body(error) => match (&error.answer, &error.reason) {
                (Some(answer), _) => status_kind(answer.status),
                (None, BodyReason::Read(error)) if error.is_timeout() => FailureKind::Timeout,
                (None, _) => FailureKind::Other,
            },
        }
    }

    fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Send(_) => None,
            Self::Status(answer) => answer.retry_after(),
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

impl From<StatusError> for Failure {
    fn from(error: StatusError) -> Self {
        HttpError::Status(error).into()
    }
}

/// An answer that wasn't a 2xx, with its body left to read.
///
/// Its `read_` methods read the body on the first call and keep it, or how reading it failed, for
/// the next, so an adapter reads why the other side refused and still makes the error a
/// [`Failure`] of its kind. They fail on a body over [`MAX_BODY`](Self::MAX_BODY) bytes, since an
/// error page can be of any size.
#[derive(thiserror::Error)]
#[error("the other side answered {}", self.status())]
pub struct StatusError {
    // Boxed, so an `HttpError` stays small.
    answered: Box<Answered>,
}

impl StatusError {
    /// The largest body the `read_` methods read.
    pub const MAX_BODY: usize = 64 * 1024;
    /// The longest wait [`retry_after`](Self::retry_after) gives; a longer one counts as none.
    pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

    /// The answer's status.
    pub fn status(&self) -> StatusCode {
        self.answered.response.status()
    }

    /// The answer's headers.
    pub fn headers(&self) -> &HeaderMap {
        self.answered.response.headers()
    }

    /// How long the answer's `Retry-After` asks to wait, when it is a number of seconds up to
    /// [`MAX_RETRY_AFTER`](Self::MAX_RETRY_AFTER); `None` when it is missing, a date, or longer,
    /// which no peer means and a caller adding it to a time could overflow on.
    pub fn retry_after(&self) -> Option<Duration> {
        let value = self.headers().get(RETRY_AFTER)?.to_str().ok()?;
        let wait = Duration::from_secs(value.trim().parse().ok()?);
        (wait <= Self::MAX_RETRY_AFTER).then_some(wait)
    }

    /// The body, parsed as JSON.
    ///
    /// Fails with [`HttpError::Body`] when it can't be read, is over `MAX_BODY` or isn't `T`.
    pub async fn read_json<T: DeserializeOwned>(&mut self) -> Result<T, HttpError> {
        let answer = self.answer();
        let bytes = self.read_bytes().await?;
        parse_json(&bytes).map_err(|reason| BodyError::of_answer(reason, answer))
    }

    /// The body, as text.
    ///
    /// Fails with [`HttpError::Body`] when it can't be read, is over `MAX_BODY` or isn't UTF-8.
    pub async fn read_text(&mut self) -> Result<String, HttpError> {
        let answer = self.answer();
        let bytes = self.read_bytes().await?;
        match std::str::from_utf8(&bytes) {
            Ok(text) => Ok(text.to_owned()),
            Err(error) => Err(BodyError::of_answer(BodyReason::NotUtf8(error), answer)),
        }
    }

    /// The body.
    ///
    /// Fails with [`HttpError::Body`] when it can't be read or is over `MAX_BODY`.
    pub async fn read_bytes(&mut self) -> Result<Vec<u8>, HttpError> {
        let answer = self.answer();
        let body = match self.answered.body.take() {
            Some(body) => body,
            None => read_capped(&mut self.answered.response).await,
        };
        let body = self.answered.body.insert(body);
        body.clone()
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
impl fmt::Debug for StatusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatusError")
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

    fn of_2xx(reason: BodyReason) -> HttpError {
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

/// Reads a 2xx answer's body, with an error that is an [`HttpError::Body`] and doesn't hold the
/// URL or the body.
pub trait ResponseExt {
    /// The body, parsed as JSON.
    fn read_json<T: DeserializeOwned>(self) -> impl Future<Output = Result<T, HttpError>> + Send;

    /// The body, as text, decoded by its `Content-Type` charset.
    fn read_text(self) -> impl Future<Output = Result<String, HttpError>> + Send;

    /// The body.
    fn read_bytes(self) -> impl Future<Output = Result<Vec<u8>, HttpError>> + Send;
}

impl ResponseExt for Response {
    async fn read_json<T: DeserializeOwned>(self) -> Result<T, HttpError> {
        let bytes = self.read_bytes().await?;
        parse_json(&bytes).map_err(BodyError::of_2xx)
    }

    async fn read_text(self) -> Result<String, HttpError> {
        self.text()
            .await
            .map_err(|error| BodyError::of_2xx(read(error)))
    }

    async fn read_bytes(self) -> Result<Vec<u8>, HttpError> {
        let bytes = self.bytes().await;
        Ok(bytes
            .map_err(|error| BodyError::of_2xx(read(error)))?
            .to_vec())
    }
}

/// An answer and its body once read, or how reading it failed.
struct Answered {
    response: Response,
    body: Option<Result<Vec<u8>, BodyReason>>,
}

#[derive(Debug, Clone, thiserror::Error)]
enum BodyReason {
    // In an `Arc`, so a kept failure is given again to each read.
    #[error("failed to read it")]
    Read(#[source] Arc<reqwest::Error>),
    #[error("it is over {} bytes", StatusError::MAX_BODY)]
    TooLarge,
    #[error("it isn't the expected JSON, {category} at line {line} column {column}")]
    NotJson {
        category: &'static str,
        line: usize,
        column: usize,
    },
    #[error("it isn't UTF-8")]
    NotUtf8(#[source] Utf8Error),
}

#[derive(Debug, Clone, Copy)]
struct Answer {
    status: StatusCode,
    retry_after: Option<Duration>,
}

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

/// `bytes` parsed as JSON, failing with where the parse failed but not serde's message, which
/// quotes the body.
fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, BodyReason> {
    serde_json::from_slice(bytes).map_err(|error| BodyReason::NotJson {
        category: match error.classify() {
            Category::Io => "an I/O error",
            Category::Syntax => "a syntax error",
            Category::Data => "a value of the wrong type or shape",
            Category::Eof => "an early end",
        },
        line: error.line(),
        column: error.column(),
    })
}

/// `response`'s body, up to [`StatusError::MAX_BODY`] bytes.
async fn read_capped(response: &mut Response) -> Result<Vec<u8>, BodyReason> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(read)? {
        if body.len() + chunk.len() > StatusError::MAX_BODY {
            return Err(BodyReason::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn read(error: reqwest::Error) -> BodyReason {
    BodyReason::Read(Arc::new(error.without_url()))
}
