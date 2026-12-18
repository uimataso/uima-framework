//! Calls another system's HTTP API through reqwest, with a timeout, a log and
//! metrics for each request, and errors that become a
//! [`Failure`](uima_core::Failure) of the right kind.
//!
//! # Examples
//!
//! An adapter builds the request with reqwest's `RequestBuilder` and sends it
//! through [`HttpClient::send`], which names it for the log and the metrics. An
//! answer of 404 is an outcome of the port's contract here, and every other failure
//! a `Failure`:
//!
//! ```no_run
//! # async fn run() -> anyhow::Result<()> {
//! use uima_client_http_reqwest::{HttpClient, HttpError};
//! use uima_client_http_reqwest::reqwest::{StatusCode, Url};
//! use uima_core::{PortError, PortResult};
//!
//! #[derive(serde::Deserialize)]
//! struct Session {
//!     status: String,
//! }
//!
//! struct NotFound;
//!
//! async fn get_session(http: &HttpClient, id: &str) -> PortResult<Session, NotFound> {
//!     // An empty id, or `.` or `..`, which `url` drops, would ask for every session; any other id
//!     // is pushed as one segment, encoded, so an id like `../refunds` stays in it.
//!     if id.is_empty() || id == "." || id == ".." {
//!         return Err(PortError::Contract(NotFound));
//!     }
//!     let mut url = Url::parse("https://payment.example/sessions").expect("a valid URL");
//!     url.path_segments_mut()
//!         .expect("an http URL has a path")
//!         .push(id);
//!     match http.send("get_session", http.get(url)).await {
//!         Ok(response) => Ok(response.json().await?),
//!         Err(HttpError::Response(answer)) if answer.status() == StatusCode::NOT_FOUND => {
//!             Err(PortError::Contract(NotFound))
//!         }
//!         Err(error) => Err(error.into()),
//!     }
//! }
//!
//! let http = HttpClient::new("payment")?;
//! let session = get_session(&http, "s-1").await;
//! # Ok(())
//! # }
//! ```
//!
//! An [`HttpError`] is also a plain `Error`, so `?` puts it in an `anyhow::Error`
//! too, but its kind then shows only to a caller that downcasts it; a port returns
//! a `PortResult` to keep it.
//!
//! # Secrets
//!
//! A request's URL and body can carry secrets, such as a signature in the query,
//! and a response's body a token. So neither the log nor an [`HttpError`]'s message
//! holds them. The log has the peer, the request's operation, method and host, and
//! the answer's status, and an error's message what failed and the status, never
//! the URL or a body.
//!
//! # Clippy
//!
//! A request sent around [`HttpClient::send`] has no log or metrics, and its errors
//! hold the URL. So a project that uses this crate bans reqwest's own ways to send
//! one in its `clippy.toml`, as U-CLIPPY-TOML in the framework's rules asks:
//!
//! ```toml
//! disallowed-methods = [
//!   { path = "reqwest::RequestBuilder::send", reason = "U-CLIPPY-TOML: use uima_client_http_reqwest::HttpClient::send" },
//!   { path = "reqwest::Client::execute", reason = "U-CLIPPY-TOML: use uima_client_http_reqwest::HttpClient::send" },
//!   { path = "reqwest::get", reason = "U-CLIPPY-TOML: use uima_client_http_reqwest::HttpClient::send" },
//! ]
//! ```

pub use reqwest;

mod body;
mod client;
mod error;
mod response;

#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

pub use body::BodyError;
pub use client::{HttpClient, HttpClientMetrics};
pub use error::{ErrorResponse, HttpError};
pub use response::HttpResponse;
