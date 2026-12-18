//! [`BodyError`], and reading an answer's body into one.

use std::error::Error;
use std::fmt;
use std::str::Utf8Error;
use std::time::Duration;

use reqwest::{Response, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::error::Category;

use crate::HttpError;

/// Why an answer's body couldn't be read or parsed, telling where a parse failed
/// but never what the body holds.
#[derive(Debug)]
pub struct BodyError {
    pub(crate) reason: BodyReason,
    /// The answer that wasn't a 2xx, when the body was its.
    pub(crate) answer: Option<ErrorAnswer>,
}

impl BodyError {
    /// Whose body it is, for [`HttpError::Body`]'s message.
    pub(crate) fn whose(&self) -> String {
        match &self.answer {
            Some(answer) => format!("{} answer's body", answer.status),
            None => "response body".to_owned(),
        }
    }

    pub(crate) fn of_error_response(reason: BodyReason, answer: ErrorAnswer) -> HttpError {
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

    /// The error for a 2xx body that reqwest failed to read.
    pub(crate) fn of_2xx_read(error: reqwest::Error) -> HttpError {
        Self::of_2xx(BodyReason::from_read_error(error))
    }
}

/// Shows only its reason, whose source is its own, so a chain of messages tells the
/// reason once.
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
    #[error("it is over {max} bytes")]
    TooLarge { max: usize },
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
    /// The reason a body couldn't be read, without the URL its error holds.
    fn from_read_error(error: reqwest::Error) -> Self {
        Self::Read(error.without_url())
    }
}

/// What a body error keeps of the answer that wasn't a 2xx, for its failure's kind.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ErrorAnswer {
    pub(crate) status: StatusCode,
    pub(crate) retry_after: Option<Duration>,
}

/// `response`'s body, up to `max` bytes.
pub(crate) async fn read_capped(
    response: &mut Response,
    max: usize,
) -> Result<Vec<u8>, BodyReason> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(BodyReason::from_read_error)?
    {
        if body.len() + chunk.len() > max {
            return Err(BodyReason::TooLarge { max });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// `bytes` parsed as JSON, failing with where the parse failed but not serde's
/// message, which quotes the body.
pub(crate) fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, BodyReason> {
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
