//! [`HttpResponse`], a 2xx answer with its body left to read.

use std::fmt;

use reqwest::header::HeaderMap;
use reqwest::{Response, StatusCode};
use serde::de::DeserializeOwned;

use crate::HttpError;
use crate::body::{BodyError, parse_json};

/// A 2xx answer, from [`HttpClient::send`](crate::HttpClient::send), with its body
/// left to read.
///
/// Its read methods read the whole body, bounded only by the request's timeout or
/// its client's, and fail with an [`HttpError::Body`], which doesn't hold the URL
/// or the body, unlike reqwest's `Response`. [`into_inner`](Self::into_inner) gives
/// that `Response`, to read the body in chunks.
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
    /// # Errors
    ///
    /// Fails with [`HttpError::Body`] when it can't be read or isn't `T`.
    pub async fn json<T: DeserializeOwned>(self) -> Result<T, HttpError> {
        let bytes = self.bytes().await?;
        parse_json(&bytes).map_err(BodyError::of_2xx)
    }

    /// The body, as text, decoded by its `Content-Type` charset.
    ///
    /// # Errors
    ///
    /// Fails with [`HttpError::Body`] when it can't be read.
    pub async fn text(self) -> Result<String, HttpError> {
        self.response.text().await.map_err(BodyError::of_2xx_read)
    }

    /// The body.
    ///
    /// # Errors
    ///
    /// Fails with [`HttpError::Body`] when it can't be read.
    pub async fn bytes(self) -> Result<Vec<u8>, HttpError> {
        let bytes = self
            .response
            .bytes()
            .await
            .map_err(BodyError::of_2xx_read)?;
        Ok(Vec::from(bytes))
    }

    /// reqwest's `Response`, for what this doesn't do, such as reading the body in
    /// chunks.
    ///
    /// Its errors hold the URL; `without_url` takes it out.
    pub fn into_inner(self) -> Response {
        self.response
    }

    pub(crate) fn new(response: Response) -> Self {
        Self { response }
    }
}

/// Shows only the status, since the URL and headers can carry secrets.
impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}
