//! Signs and verifies the access tokens a service issues to its users.
//!
//! # Examples
//!
//! A service signs a token with the user's id as its subject and its own payload, such as the
//! user's role, and verifies the token the user sends back:
//!
//! ```
//! use uima_auth::jwt::{AccessTtl, Jwt, JwtSecret, VerifyError};
//! use uima_time::jiff::Timestamp;
//! # use uima_time::{Clock as _, SystemClock};
//!
//! #[derive(serde::Serialize, serde::Deserialize)]
//! struct Access {
//!     role: String,
//! }
//!
//! fn check(now: Timestamp) -> Result<(), VerifyError> {
//!     let secret = JwtSecret::new("from-the-env-at-least-32-characters").unwrap();
//!     let jwt = Jwt::new(secret, "payment", AccessTtl::from_secs(60 * 60));
//!
//!     let access = Access { role: "member".into() };
//!     let signed = jwt.sign("user-7", &access, now).unwrap();
//!
//!     let claims = jwt.verify::<Access>(signed.token.expose(), now)?;
//!     assert_eq!(claims.subject, "user-7");
//!     assert_eq!(claims.payload.role, "member");
//!     Ok(())
//! }
//! # check(SystemClock.now()).unwrap();
//! ```

pub mod jwt;
