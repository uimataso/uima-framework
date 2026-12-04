//! [`HttpResponse`], a 2xx answer with its body left to read.

use std::fmt;

use reqwest::header::HeaderMap;
use reqwest::{Response, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::error::Category;

use crate::HttpError;
use crate::error::{BodyError, BodyReason};

/// A 2xx answer, from [`HttpClient::send`](crate::HttpClient::send), with its body left to read.
///
/// Its read methods read the whole body, bounded only by the timeout, and fail with an
/// [`HttpError::Body`], which doesn't hold the URL or the body, unlike reqwest's `Response`.
/// [`into_inner`](Self::into_inner) reads it in chunks.
pub struct HttpResponse {
    response: Response,
}

impl HttpResponse {
    /// The answer's status.
    pub fn status(&self) -> StatusCode {
        self.response.status()
    }

    /// The answer's headers.
    pub fn headers(&self) -> &HeaderMap {
        self.response.headers()
    }

    /// The body, parsed as JSON.
    ///
    /// Fails with [`HttpError::Body`] when it can't be read or isn't `T`.
    pub async fn json<T: DeserializeOwned>(self) -> Result<T, HttpError> {
        let bytes = self.bytes().await?;
        parse_json(&bytes).map_err(BodyError::of_2xx)
    }

    /// The body, as text, decoded by its `Content-Type` charset.
    ///
    /// Fails with [`HttpError::Body`] when it can't be read.
    pub async fn text(self) -> Result<String, HttpError> {
        self.response
            .text()
            .await
            .map_err(|error| BodyError::of_2xx(BodyReason::from_read_error(error)))
    }

    /// The body.
    ///
    /// Fails with [`HttpError::Body`] when it can't be read.
    pub async fn bytes(self) -> Result<Vec<u8>, HttpError> {
        let bytes = self.response.bytes().await;
        Ok(Vec::from(bytes.map_err(|error| {
            BodyError::of_2xx(BodyReason::from_read_error(error))
        })?))
    }

    /// reqwest's `Response`, for what this doesn't do, such as reading the body in chunks.
    ///
    /// Its errors hold the URL; `without_url` takes it out.
    pub fn into_inner(self) -> Response {
        self.response
    }

    pub(crate) fn new(response: Response) -> Self {
        Self { response }
    }

    /// The body, up to `max` bytes.
    pub(crate) async fn read_capped(&mut self, max: usize) -> Result<Vec<u8>, BodyReason> {
        let mut body = Vec::new();
        while let Some(chunk) = self
            .response
            .chunk()
            .await
            .map_err(BodyReason::from_read_error)?
        {
            if body.len() + chunk.len() > max {
                return Err(BodyReason::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }
}

/// Only the status, since the URL and headers can carry secrets.
impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

/// `bytes` parsed as JSON, failing with where the parse failed but not serde's message, which
/// quotes the body.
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
