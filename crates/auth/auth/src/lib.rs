//! Authenticates a service's users, with the access tokens it issues them, the refresh tokens they
//! trade for new ones, and the passwords or OpenID Connect providers they sign in with.
//!
//! # Examples
//!
//! A service signs a token with the user's id as its subject and its own payload, such as the
//! user's role, and verifies the token the user sends back:
//!
//! ```
//! use uima_auth::jwt::{
//!     AccessTokenKey as _, AccessTokenSecret, AccessTtl, Hs256AccessTokenKey, VerifyError,
//! };
//! use uima_time::jiff::Timestamp;
//! # use uima_time::{Clock as _, SystemClock};
//!
//! #[derive(serde::Serialize, serde::Deserialize)]
//! struct Access {
//!     role: String,
//! }
//!
//! fn check(now: Timestamp) -> Result<(), VerifyError> {
//!     let secret = AccessTokenSecret::new("from-the-env-at-least-32-characters").unwrap();
//!     let key = Hs256AccessTokenKey::new(secret, "payment", AccessTtl::from_secs(60 * 60));
//!
//!     let access = Access { role: "member".into() };
//!     let issued = key.sign("user-7", &access, now).unwrap();
//!
//!     let claims = key.verify::<Access>(issued.token.expose(), now)?;
//!     assert_eq!(claims.subject, "user-7");
//!     assert_eq!(claims.payload.role, "member");
//!     Ok(())
//! }
//! # check(SystemClock.now()).unwrap();
//! ```
//!
//! # Features
//!
//! - `testing`: adds `oidc::testing`, `password::testing`, `refresh::testing` and
//!   `refresh::contract`.

pub mod jwt;
pub mod oidc;
pub mod password;
pub mod refresh;
