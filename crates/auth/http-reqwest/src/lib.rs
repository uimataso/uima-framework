//! Verifies the ID tokens of users who signed in with Firebase, for the
//! [`OidcVerifier`](uima_auth::oidc::OidcVerifier) port.
//!
//! # Examples
//!
//! ```
//! use uima_auth_http_reqwest::{FirebaseOidcVerifier, FirebaseProjectId};
//! use uima_client_http_reqwest::HttpClient;
//!
//! # fn run() -> anyhow::Result<()> {
//! let project = FirebaseProjectId::new("my-project")?;
//! let verifier = FirebaseOidcVerifier::new(HttpClient::new("firebase")?, &project);
//! # Ok(())
//! # }
//! # run().unwrap();
//! ```

mod firebase;
mod id_token;
mod keys;

#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

pub use firebase::{FirebaseOidcVerifier, FirebaseProjectId};
