//! Authenticates a service's users, with the access tokens it issues them, the
//! refresh tokens they trade for new ones, and the passwords or OpenID Connect
//! providers they sign in with.
//!
//! # Examples
//!
//! A service signs a token with the user's id as its subject and its own payload,
//! such as the user's role, and verifies the token the user sends back:
//!
//! ```
//! use std::error::Error;
//!
//! use uima_auth::jwt::{AccessTokenKey as _, AccessTokenSecret, AccessTtl, Hs256AccessTokenKey};
//! use uima_time::jiff::Timestamp;
//! # use uima_time::{Clock as _, SystemClock};
//!
//! #[derive(serde::Serialize, serde::Deserialize)]
//! struct Access {
//!     role: String,
//! }
//!
//! fn check(now: Timestamp) -> Result<(), Box<dyn Error>> {
//!     let secret = AccessTokenSecret::new("from-the-env-at-least-32-characters")?;
//!     let key = Hs256AccessTokenKey::new(secret, "payment", AccessTtl::from_secs(60 * 60));
//!
//!     let access = Access { role: "member".into() };
//!     let issued = key.sign("user-7", &access, now)?;
//!
//!     let claims = key.verify::<Access>(issued.token.expose(), now)?;
//!     assert_eq!(claims.subject, "user-7");
//!     assert_eq!(claims.payload.role, "member");
//!     Ok(())
//! }
//! # check(SystemClock.now())?;
//! # Ok::<_, Box<dyn Error>>(())
//! ```
//!
//! A service signs a user in with a password, giving an access token and a refresh
//! token, and trades the refresh token for a new pair when the access token
//! expires:
//!
//! ```
//! use serde::Serialize;
//! use uima_auth::jwt::{
//!     AccessTokenKey as _, HasAccessTokenKey, Hs256AccessTokenKey, IssuedAccessToken,
//! };
//! # use uima_auth::jwt::{AccessTokenSecret, AccessTtl};
//! use uima_auth::password::{HashedPassword, Password, PasswordHasher, Verified};
//! use uima_auth::refresh::{
//!     HasRefreshTokenIssuer, HasRefreshTokenRotator, RefreshError, RefreshToken,
//!     RefreshTokenIssuer as _, RefreshTokenManager, RefreshTokenRotator as _,
//! };
//! # use uima_auth::refresh::{RefreshIdleTtl, RefreshPolicy};
//! # use uima_auth::{password::testing::fast_hasher, refresh::testing::MemoryRefreshTokenStore};
//! use uima_core::{Failure, FailureKind, Uuid};
//! use uima_port_macro::HasPort;
//! use uima_time::jiff::Timestamp;
//! use uima_time::{Clock as _, HasClock, SystemClock};
//!
//! #[derive(HasPort)]
//! struct Ctx {
//!     #[has_port(AccessTokenKey)]
//!     access_tokens: Hs256AccessTokenKey,
//!     #[has_port(RefreshTokenIssuer, RefreshTokenRotator)]
//!     refresh_tokens: RefreshTokenManager<MemoryRefreshTokenStore>,
//!     #[has_port(Clock)]
//!     clock: SystemClock,
//! #   #[has_port(Users)]
//! #   users: MemoryUsers,
//! }
//! # #[uima_port_macro::has_port]
//! # trait Users: Send + Sync {
//! #     fn replace_password_hash(
//! #         &self,
//! #         id: Uuid,
//! #         old: &HashedPassword,
//! #         new: &HashedPassword,
//! #     ) -> impl Future<Output = Result<(), Failure>> + Send;
//! # }
//! # /// The one user's id and hash.
//! # #[derive(Default)]
//! # struct MemoryUsers(std::sync::Mutex<Option<(Uuid, HashedPassword)>>);
//! # impl Users for MemoryUsers {
//! #     async fn replace_password_hash(
//! #         &self,
//! #         id: Uuid,
//! #         old: &HashedPassword,
//! #         new: &HashedPassword,
//! #     ) -> Result<(), Failure> {
//! #         let mut kept = self.0.lock().unwrap();
//! #         if let Some((kept_id, hash)) = kept.as_mut()
//! #             && *kept_id == id
//! #             && hash.expose() == old.expose()
//! #         {
//! #             *hash = new.clone();
//! #         }
//! #         Ok(())
//! #     }
//! # }
//!
//! /// The service's own claims, such as the user's role.
//! #[derive(Serialize)]
//! struct Access {}
//!
//! struct Tokens {
//!     access: IssuedAccessToken,
//!     refresh: RefreshToken,
//! }
//!
//! /// The tokens of a user whose password matches the hash kept, or `None` when it doesn't or
//! /// no user has the email. A hash at other parameters than the hasher's is replaced with the
//! /// rehash, through the service's own port to its users, only where it is still the one
//! /// checked, so a password changed since isn't undone.
//! async fn sign_in(
//!     ctx: &(impl HasAccessTokenKey + HasRefreshTokenIssuer + HasUsers + HasClock),
//!     hasher: &PasswordHasher,
//!     user: Option<(Uuid, HashedPassword)>,
//!     typed: &Password,
//! ) -> Result<Option<Tokens>, Failure> {
//!     let verified = hasher.verify(typed, user.as_ref().map(|(_, hash)| hash)).await;
//!     let id = match (verified, user) {
//!         (Verified::Match, Some((id, _))) => id,
//!         (Verified::Rehashed(new), Some((id, old))) => {
//!             ctx.users().replace_password_hash(id, &old, &new).await?;
//!             id
//!         }
//!         _ => return Ok(None),
//!     };
//!     let now = ctx.clock().now();
//!     let issued = ctx.refresh_token_issuer().issue(&id, now).await?;
//!     Ok(Some(tokens(ctx, id, issued.token, now)?))
//! }
//!
//! /// A new pair for `token`, which a JSON API refuses with `invalid-refresh-token` on a
//! /// [`RefreshError::Invalid`] or [`RefreshError::Reused`].
//! async fn refresh(
//!     ctx: &(impl HasAccessTokenKey + HasRefreshTokenRotator + HasClock),
//!     token: &RefreshToken,
//! ) -> Result<Tokens, RefreshError> {
//!     let now = ctx.clock().now();
//!     let refreshed = ctx.refresh_token_rotator().refresh::<Uuid>(token, now).await?;
//!     // Here the service checks the user may still sign in, unless it revokes their sign-ins
//!     // when it disables them.
//!     Ok(tokens(ctx, refreshed.subject, refreshed.token, now)?)
//! }
//!
//! fn tokens(
//!     ctx: &impl HasAccessTokenKey,
//!     id: Uuid,
//!     refresh: RefreshToken,
//!     now: Timestamp,
//! ) -> Result<Tokens, Failure> {
//!     let access = ctx
//!         .access_token_key()
//!         .sign(&id.to_string(), &Access {}, now)
//!         .map_err(|error| Failure::new(FailureKind::Other, error))?;
//!     Ok(Tokens { access, refresh })
//! }
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let secret = AccessTokenSecret::new("from-the-env-at-least-32-characters")?;
//! # let ctx = Ctx {
//! #     access_tokens: Hs256AccessTokenKey::new(secret, "payment", AccessTtl::from_secs(60 * 60)),
//! #     refresh_tokens: RefreshTokenManager::new(
//! #         MemoryRefreshTokenStore::default(),
//! #         RefreshPolicy::new(RefreshIdleTtl::from_secs(30 * 24 * 60 * 60)),
//! #     ),
//! #     clock: SystemClock,
//! #     users: MemoryUsers::default(),
//! # };
//! # let hasher = fast_hasher();
//! # let password = Password::new("correct horse")?;
//! # let id = Uuid::now_v7();
//! # let kept = || {
//! #     let users = ctx.users.0.lock().unwrap();
//! #     users.as_ref().map_or_else(String::new, |(_, hash)| hash.expose().to_owned())
//! # };
//! # // A hash at other parameters than the hasher's, which the sign-in replaces.
//! # let old = PasswordHasher::new().hash(&password).await;
//! # *ctx.users.0.lock().unwrap() = Some((id, old.clone()));
//! # let wrong = Password::new("wrong horse")?;
//! # assert!(sign_in(&ctx, &hasher, Some((id, old.clone())), &wrong).await?.is_none());
//! # assert!(sign_in(&ctx, &hasher, None, &password).await?.is_none());
//! # assert_eq!(kept(), old.expose());
//! # sign_in(&ctx, &hasher, Some((id, old.clone())), &password).await?.ok_or("no tokens")?;
//! # let rehash = kept();
//! # assert_ne!(rehash, old.expose());
//! # let user = Some((id, HashedPassword::new(rehash.clone())?));
//! # let signed_in = sign_in(&ctx, &hasher, user, &password).await?.ok_or("no tokens")?;
//! # assert_eq!(kept(), rehash);
//! # // A sign-in that read the old hash before the password changed doesn't undo the change.
//! # let changed = hasher.hash(&Password::new("new horse")?).await;
//! # *ctx.users.0.lock().unwrap() = Some((id, changed.clone()));
//! # sign_in(&ctx, &hasher, Some((id, old)), &password).await?.ok_or("no tokens")?;
//! # assert_eq!(kept(), changed.expose());
//! # let refreshed = refresh(&ctx, &signed_in.refresh).await?;
//! # assert_ne!(refreshed.refresh.expose(), signed_in.refresh.expose());
//! # for tokens in [signed_in, refreshed] {
//! #     let claims = ctx.access_tokens.verify::<serde_json::Value>(
//! #         tokens.access.token.expose(), ctx.clock.now())?;
//! #     assert_eq!(claims.subject, id.to_string());
//! # }
//! # Ok(())
//! # }
//! ```
//!
//! With OpenID Connect, [`oidc::OidcVerifier::verify`] takes the password's place,
//! and the service finds or adds the user it gives. The service also runs a
//! [`refresh::PurgeJob`], or its ended sign-ins stay in the store.
//!
//! # Features
//!
//! - `testing`: adds `jwt::testing`, `oidc::testing`, `password::testing`,
//!   `refresh::testing`, and the contracts `jwt::contract`, `oidc::contract` and
//!   `refresh::contract`.

pub mod jwt;
pub mod oidc;
pub mod password;
pub mod refresh;
