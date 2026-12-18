//! The refresh tokens a service's users trade for new access tokens.
//!
//! [`RefreshTokenIssuer`] issues and revokes them, [`RefreshTokenRotator`] trades
//! them and rotates them as RFC 9700 asks of a mobile app's or a browser's, and
//! [`RefreshTokenManager`] does both with a [`RefreshTokenStore`].
//!
//! Each sign-in is a family of the tokens rotated from its first, the grant of RFC
//! 9700 and the token family of Auth0. A refresh gives the next token and spends
//! the one traded in. A spent token traded again means two parties hold the
//! family's tokens, so the whole family is revoked, signing out both the user and
//! whoever stole it; only the token traded in just before the newest is taken
//! again, for a [`RefreshGrace`] after it was traded, as a client sends two
//! refreshes at once.
//!
//! A sign-in expires once it goes [`RefreshIdleTtl`] without a refresh, and, for a
//! [`RefreshPolicy`] given one, [`RefreshMaxTtl`] after it began however often it
//! is refreshed. It stays in the store until a [`PurgeJob`] deletes it, which the
//! service runs. The store keeps only each token's SHA-256, so a leaked row can't
//! be traded in.
//!
//! # Examples
//!
//! A service issues a token when the user signs in, and trades it for the next one
//! with each new access token, which it signs for the subject the refresh gives:
//!
//! ```
//! use uima_auth::refresh::{
//!     HasRefreshTokenIssuer, HasRefreshTokenRotator, RefreshError, RefreshIdleTtl, RefreshMaxTtl,
//!     RefreshPolicy, RefreshTokenIssuer as _, RefreshTokenManager, RefreshTokenRotator as _,
//! };
//! # use uima_auth::refresh::testing::MemoryRefreshTokenStore;
//! use uima_core::Uuid;
//! use uima_port_macro::HasPort;
//! use uima_time::jiff::Timestamp;
//! # use uima_time::{Clock as _, SystemClock};
//!
//! const IDLE: RefreshIdleTtl = RefreshIdleTtl::from_secs(30 * 24 * 60 * 60);
//! const MAX: RefreshMaxTtl = RefreshMaxTtl::from_secs(365 * 24 * 60 * 60);
//!
//! #[derive(HasPort)]
//! struct Ctx {
//!     #[has_port(RefreshTokenIssuer, RefreshTokenRotator)]
//!     refresh_tokens: RefreshTokenManager<MemoryRefreshTokenStore>,
//! }
//!
//! async fn sign_in_and_refresh(
//!     ctx: &(impl HasRefreshTokenIssuer + HasRefreshTokenRotator),
//!     now: Timestamp,
//! ) -> Result<(), RefreshError> {
//!     let user = Uuid::now_v7();
//!
//!     let issued = ctx.refresh_token_issuer().issue(&user, now).await?;
//!
//!     let refreshed = ctx
//!         .refresh_token_rotator()
//!         .refresh::<Uuid>(&issued.token, now)
//!         .await?;
//!     assert_eq!(refreshed.subject, user);
//!     Ok(())
//! }
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), RefreshError> {
//! # let ctx = Ctx {
//! #     refresh_tokens: RefreshTokenManager::new(
//! #         MemoryRefreshTokenStore::default(),
//! #         RefreshPolicy::new(IDLE).with_max(MAX),
//! #     ),
//! # };
//! # sign_in_and_refresh(&ctx, SystemClock.now()).await
//! # }
//! ```

use std::fmt::{self, Display};
use std::future::Future;
use std::str::FromStr;
use std::time::Duration;

use anyhow::anyhow;
use sha2::{Digest as _, Sha256};
use tracing::warn;
use uima_core::{Failure, FailureKind};
use uima_metrics::{Counter, metrics};
use uima_time::jiff::Timestamp;

mod purge;
mod store;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
#[cfg(test)]
mod tests;

pub use purge::PurgeJob;
#[cfg(feature = "testing")]
pub use store::contract;
pub use store::{Family, Found, NewFamily, RefreshTokenStore, Rotation, Written};

/// How many times a refresh finds its token and writes before it fails as a
/// conflict.
// Another refresh that writes first moves the family on, so a second try finds the token within
// the grace, or without one fails as a conflict; a third would only find it two generations
// behind.
const ATTEMPTS: usize = 2;

/// Issues and revokes a service's refresh tokens, each for the user it is for as a
/// `T`, such as the user's id.
///
/// Times come from the caller, never the system clock. The sign-ins it keeps are of
/// one kind of subject, as the text of a `T` tells nothing of its kind, so a
/// service with users and admins keeps each in a store of its own. Both add to the
/// one reuse counter of [`RefreshMetrics`], and only the family in the reuse
/// warning tells them apart.
#[uima_port_macro::has_port]
pub trait RefreshTokenIssuer: Send + Sync {
    /// The first token of a new sign-in of `subject`, at `now`.
    ///
    /// # Errors
    ///
    /// Fails with a [`Failure`] when `subject`'s text isn't a [`Subject`], or doesn't
    /// parse back as a `T` with the same text, and when the store fails.
    ///
    /// # Panics
    ///
    /// When `now` is so near the end of time that the sign-in's expiry is past it, when
    /// the OS can't give random bytes, or when the system clock is before 1970.
    fn issue<T: Display + FromStr + Sync>(
        &self,
        subject: &T,
        now: Timestamp,
    ) -> impl Future<Output = Result<IssuedRefreshToken, Failure>> + Send;

    /// Revokes the sign-in of `token`, as signing out does, and gives who signed in, or
    /// `None` for a token unknown or whose sign-in is revoked already.
    ///
    /// A spent token, or one whose sign-in expired but isn't purged yet, revokes its
    /// sign-in too, without counting as a reuse, since a client that lost its newer
    /// token signs out with the one it has.
    ///
    /// # Errors
    ///
    /// Fails with a [`Failure`] when the store fails, and, revoking nothing, when the
    /// subject kept doesn't parse as a `T`.
    fn revoke<T: FromStr + Send>(
        &self,
        token: &RefreshToken,
    ) -> impl Future<Output = Result<Option<Revoked<T>>, Failure>> + Send;

    /// Revokes every sign-in of `subject`, such as when their password changes.
    ///
    /// A sign-in issued after it isn't revoked, even one whose password was checked
    /// before the change, so the service checks the password again as it issues, or
    /// keeps signing in and changing the password from running at once.
    ///
    /// Gives how many it revoked, 0 for a `subject` whose text isn't a [`Subject`].
    ///
    /// # Errors
    ///
    /// Fails with a [`Failure`] when the store fails.
    fn revoke_subject<T: Display + Sync>(
        &self,
        subject: &T,
    ) -> impl Future<Output = Result<u64, Failure>> + Send;
}

/// Serves [`RefreshTokenIssuer`] through an issuer it lends per call, which borrows
/// its connection from `self`.
///
/// A store's crate gives the store, and an app implements this on its context and
/// its transaction with a [`RefreshTokenManager`] on that store, so a sign-in
/// issued or revoked in the transaction commits with the rest of it:
///
/// ```
/// use uima_auth::refresh::{
///     FamilyUid, Found, NewFamily, RefreshPolicy, RefreshTokenIssuerOn, RefreshTokenManager,
///     RefreshTokenStore, Rotation, Subject, TokenHash, Written,
/// };
/// use uima_core::PortResult;
/// use uima_time::jiff::Timestamp;
///
/// // A store crate's store, on a borrowed connection.
/// struct Store<'a> {
///     conn: &'a Conn,
/// }
///
/// impl RefreshTokenStore for Store<'_> {
///     // ...
/// #   async fn create(&self, _: &NewFamily, _: &TokenHash) -> PortResult<()> { Ok(()) }
/// #   async fn find(&self, _: &TokenHash) -> PortResult<Option<Found>> { Ok(None) }
/// #   async fn rotate(&self, _: &Rotation) -> PortResult<Written> { Ok(Written::Stale) }
/// #   async fn add(&self, _: FamilyUid, _: u32, _: &TokenHash) -> PortResult<Written> {
/// #       Ok(Written::Stale)
/// #   }
/// #   async fn revoke(&self, _: FamilyUid) -> PortResult<()> { Ok(()) }
/// #   async fn revoke_subject(&self, _: &Subject) -> PortResult<u64> { Ok(0) }
/// #   async fn purge(&self, _: Timestamp) -> PortResult<u64> { Ok(0) }
/// }
///
/// // The app's transaction.
/// struct Transaction {
///     conn: Conn,
///     policy: RefreshPolicy,
/// }
///
/// impl RefreshTokenIssuerOn for Transaction {
///     type Issuer<'a> = RefreshTokenManager<Store<'a>>;
///
///     fn issuer_on(&self) -> RefreshTokenManager<Store<'_>> {
///         RefreshTokenManager::new(Store { conn: &self.conn }, self.policy)
///     }
/// }
/// # struct Conn;
/// ```
pub trait RefreshTokenIssuerOn: Send + Sync {
    /// The issuer lent, which borrows from `self`.
    type Issuer<'a>: RefreshTokenIssuer
    where
        Self: 'a;

    /// Lends the issuer.
    fn issuer_on(&self) -> Self::Issuer<'_>;
}

impl<U: RefreshTokenIssuerOn> RefreshTokenIssuer for U {
    async fn issue<T: Display + FromStr + Sync>(
        &self,
        subject: &T,
        now: Timestamp,
    ) -> Result<IssuedRefreshToken, Failure> {
        self.issuer_on().issue(subject, now).await
    }

    async fn revoke<T: FromStr + Send>(
        &self,
        token: &RefreshToken,
    ) -> Result<Option<Revoked<T>>, Failure> {
        self.issuer_on().revoke(token).await
    }

    async fn revoke_subject<T: Display + Sync>(&self, subject: &T) -> Result<u64, Failure> {
        self.issuer_on().revoke_subject(subject).await
    }
}

/// Trades a service's refresh tokens for the next ones of their sign-ins, which a
/// [`RefreshTokenIssuer`] issued.
///
/// A service serves it from its pool, never a transaction, since a
/// [`Reused`](RefreshError::Reused) revokes the sign-in as it fails, and a
/// transaction dropped on the error would roll the revoke back.
#[uima_port_macro::has_port]
pub trait RefreshTokenRotator: Send + Sync {
    /// Trades `token` at `now` for the next token of its sign-in, and gives who signed
    /// in.
    ///
    /// Who signed in may have been disabled since; the service checks they still may
    /// sign in, or revokes their sign-ins with
    /// [`revoke_subject`](RefreshTokenIssuer::revoke_subject) when it disables them.
    ///
    /// # Errors
    ///
    /// Fails with [`RefreshError::Invalid`] for a token unknown, revoked or expired,
    /// with [`RefreshError::Reused`] for a spent one traded again, and with
    /// [`RefreshError::Failed`] when the store fails, other refreshes of the sign-in
    /// keep writing first, or the subject kept doesn't parse as a `T`.
    ///
    /// # Panics
    ///
    /// When `now` is so near the end of time that the sign-in's expiry is past it, or
    /// when the OS can't give random bytes.
    fn refresh<T: FromStr + Send>(
        &self,
        token: &RefreshToken,
        now: Timestamp,
    ) -> impl Future<Output = Result<Refreshed<T>, RefreshError>> + Send;
}

/// A [`RefreshTokenIssuer`] and [`RefreshTokenRotator`] that keeps its sign-ins in
/// `S`.
///
/// It holds only the store and a [`RefreshPolicy`], so a service makes one for each
/// store it issues with, such as one on each transaction.
pub struct RefreshTokenManager<S> {
    store: S,
    policy: RefreshPolicy,
}

impl<S: RefreshTokenStore> RefreshTokenManager<S> {
    /// A manager keeping its sign-ins in `store`, which last and are taken again as
    /// `policy` says.
    pub fn new(store: S, policy: RefreshPolicy) -> Self {
        Self { store, policy }
    }
}

/// How long a [`RefreshTokenManager`]'s sign-ins last, and how long after a token
/// was traded it is taken again.
///
/// A service keeps one for each kind of subject, and gives it to every manager of
/// that kind, such as the one on its pool and those on its transactions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshPolicy {
    idle: Duration,
    max: Option<Duration>,
    grace: Duration,
}

impl RefreshPolicy {
    /// A policy whose sign-ins expire after `idle` without a refresh, and last while
    /// they are refreshed, with the [`RefreshGrace::DEFAULT`] grace.
    pub const fn new(idle: RefreshIdleTtl) -> Self {
        Self {
            idle: idle.get(),
            max: None,
            grace: RefreshGrace::DEFAULT.get(),
        }
    }

    /// The policy with its sign-ins expiring `max` after they began, however often they
    /// are refreshed.
    pub const fn with_max(self, max: RefreshMaxTtl) -> Self {
        Self {
            max: Some(max.get()),
            ..self
        }
    }

    /// The policy taking a token traded in again for `grace` after it was traded,
    /// instead of [`RefreshGrace::DEFAULT`].
    ///
    /// With [`RefreshGrace::ZERO`], a token is never taken again. Of refreshes of one
    /// token at once, at most one gets the next token, and the others fail as a
    /// conflict or, when one finds the token already traded, revoke the sign-in. A
    /// client must then send one refresh at a time.
    pub const fn with_grace(self, grace: RefreshGrace) -> Self {
        Self {
            grace: grace.get(),
            ..self
        }
    }
}

impl<S: RefreshTokenStore> RefreshTokenIssuer for RefreshTokenManager<S> {
    async fn issue<T: Display + FromStr + Sync>(
        &self,
        subject: &T,
        now: Timestamp,
    ) -> Result<IssuedRefreshToken, Failure> {
        let text = subject.to_string();
        if parse_subject::<T>(&text)?.to_string() != text {
            return Err(subject_unparsed());
        }
        let subject =
            Subject::new(text).map_err(|error| Failure::new(FailureKind::Other, error))?;
        let token = RefreshToken::generate();
        let family = NewFamily {
            uid: FamilyUid::generate(),
            subject,
            created_at: now,
            idle_expires_at: now + self.policy.idle,
            expires_at: self.policy.max.map(|max| now + max),
        };
        self.store.create(&family, &TokenHash::of(&token)).await?;
        Ok(IssuedRefreshToken {
            token,
            family: family.uid,
            expires_at: ends_at(family.idle_expires_at, family.expires_at),
        })
    }

    async fn revoke<T: FromStr + Send>(
        &self,
        token: &RefreshToken,
    ) -> Result<Option<Revoked<T>>, Failure> {
        let Some(found) = self.store.find(&TokenHash::of(token)).await? else {
            return Ok(None);
        };
        let subject = parse_subject(found.family.subject.as_str())?;
        self.store.revoke(found.family.uid).await?;
        Ok(Some(Revoked {
            subject,
            family: found.family.uid,
        }))
    }

    async fn revoke_subject<T: Display + Sync>(&self, subject: &T) -> Result<u64, Failure> {
        let Ok(subject) = Subject::new(subject.to_string()) else {
            return Ok(0);
        };
        Ok(self.store.revoke_subject(&subject).await?)
    }
}

impl<S: RefreshTokenStore> RefreshTokenRotator for RefreshTokenManager<S> {
    async fn refresh<T: FromStr + Send>(
        &self,
        token: &RefreshToken,
        now: Timestamp,
    ) -> Result<Refreshed<T>, RefreshError> {
        let hash = TokenHash::of(token);
        // A token found newest or within the grace, whose writes others won, was no reuse.
        let mut lost = false;
        for _ in 0..ATTEMPTS {
            let found = self.store.find(&hash).await?.ok_or(RefreshError::Invalid)?;
            let (subject, next) = match judge(&found, now, self.policy.grace) {
                Judged::Invalid => return Err(RefreshError::Invalid),
                Judged::Reused if lost => break,
                Judged::Reused => return Err(self.revoke_reused(&found.family).await?),
                Judged::Rotate => (
                    parse_subject(found.family.subject.as_str())?,
                    self.rotate(&found, now).await?,
                ),
                Judged::Again => (
                    parse_subject(found.family.subject.as_str())?,
                    self.again(&found).await?,
                ),
            };
            if let Some((token, expires_at)) = next {
                return Ok(Refreshed {
                    subject,
                    family: found.family.uid,
                    token,
                    expires_at,
                });
            }
            lost = true;
        }
        Err(Failure::new(
            FailureKind::Conflict,
            anyhow!("the sign-in moved on under the refresh"),
        )
        .into())
    }
}

impl<S: RefreshTokenStore> RefreshTokenManager<S> {
    /// Moves the token's family to the next generation, giving its first token and when
    /// the sign-in expires, or `None` when the family moved on first.
    async fn rotate(
        &self,
        found: &Found,
        now: Timestamp,
    ) -> Result<Option<(RefreshToken, Timestamp)>, Failure> {
        let next = RefreshToken::generate();
        let idle_expires_at = now + self.policy.idle;
        let rotation = Rotation {
            family: found.family.uid,
            from: found.generation,
            token: TokenHash::of(&next),
            at: now,
            idle_expires_at,
        };
        let written = self.store.rotate(&rotation).await?;
        Ok(written_then(
            written,
            next,
            ends_at(idle_expires_at, found.family.expires_at),
        ))
    }

    /// Another token of the family's newest generation, and when the sign-in expires,
    /// or `None` when the family moved on first.
    async fn again(&self, found: &Found) -> Result<Option<(RefreshToken, Timestamp)>, Failure> {
        let family = &found.family;
        let next = RefreshToken::generate();
        let written = self
            .store
            .add(family.uid, family.generation, &TokenHash::of(&next))
            .await?;
        Ok(written_then(
            written,
            next,
            ends_at(family.idle_expires_at, family.expires_at),
        ))
    }

    /// Revokes the family of a token traded again, and gives the error to answer with.
    async fn revoke_reused(&self, family: &Family) -> Result<RefreshError, Failure> {
        self.store.revoke(family.uid).await?;
        RefreshMetrics::reuses().increment(1);
        warn!(
            family = %family.uid,
            "a spent refresh token was traded again, so its sign-in is revoked"
        );
        Ok(RefreshError::Reused)
    }
}

impl<S> fmt::Debug for RefreshTokenManager<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefreshTokenManager")
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

/// The counters of a service's refresh tokens, such as the spent tokens traded in
/// again.
#[metrics]
pub struct RefreshMetrics {
    /// Spent refresh tokens traded again, each revoking its sign-in.
    #[metric(name = "auth_refresh_token_reuses_total")]
    reuses: Counter,
}

/// A new sign-in's first refresh token, from [`RefreshTokenIssuer::issue`].
#[derive(Debug)]
pub struct IssuedRefreshToken {
    pub token: RefreshToken,
    /// The sign-in, as the warning of a reuse names it, so a service that logs it here
    /// can tell whose sign-in a reuse revoked.
    pub family: FamilyUid,
    /// When the sign-in expires unless refreshed before.
    pub expires_at: Timestamp,
}

/// The next refresh token of a sign-in, from [`RefreshTokenRotator::refresh`].
#[derive(Debug)]
pub struct Refreshed<T> {
    /// Who signed in.
    pub subject: T,
    /// The sign-in, as [`IssuedRefreshToken::family`].
    pub family: FamilyUid,
    pub token: RefreshToken,
    /// When the sign-in expires unless refreshed before.
    pub expires_at: Timestamp,
}

/// The sign-in [`RefreshTokenIssuer::revoke`] revoked.
#[derive(Debug)]
pub struct Revoked<T> {
    /// Who signed in.
    pub subject: T,
    /// The sign-in, as [`IssuedRefreshToken::family`].
    pub family: FamilyUid,
}

/// Why [`RefreshTokenRotator::refresh`] gave no token.
///
/// A JSON API answers [`Invalid`](Self::Invalid) and [`Reused`](Self::Reused)
/// alike, with `uima-http-api`'s `invalid-refresh-token`, as the client signs in
/// again after either.
#[derive(Debug, thiserror::Error)]
pub enum RefreshError {
    /// The token is unknown, revoked or expired.
    #[error("the refresh token is unknown, revoked or expired")]
    Invalid,
    /// The token was spent before, and isn't the one spent just before the newest
    /// within the manager's [`RefreshGrace`]; its sign-in is now revoked.
    #[error("the refresh token was spent before, so its sign-in is revoked")]
    Reused,
    /// The store failed, with [`Conflict`](FailureKind::Conflict) when other refreshes
    /// of the sign-in kept writing first, and [`Other`](FailureKind::Other) when the
    /// subject kept for it doesn't parse as a `T`.
    ///
    /// After a conflict the sign-in has moved on without the token, so trading it again
    /// is a reuse; the service answers the conflict as an error instead of retrying
    /// with it.
    #[error(transparent)]
    Failed(#[from] Failure),
}

impl From<uima_core::PortError<!>> for RefreshError {
    fn from(error: uima_core::PortError<!>) -> Self {
        Self::Failed(error.into())
    }
}

uima_core::uid!(
    /// A sign-in, which the refresh tokens rotated from its first share.
    pub FamilyUid
);

uima_core::text!(
    /// Who signed in, as the text of the `T` it was issued for, of 1 to 255 characters
    /// without a NUL and kept with the whitespace around it.
    pub Subject,
    len = 1..=255,
    chars = |c| c != '\0',
    trim = false,
);

uima_core::secret!(
    /// A refresh token, 64 lowercase hex characters of 32 random bytes, kept out of
    /// logs.
    ///
    /// It has no `Deserialize`, so that a malformed one is refused as an invalid
    /// refresh token, not as an invalid body. A request body takes it as a `String` and
    /// makes it with `new`.
    pub RefreshToken,
    len = 64..=64,
    chars = |c| matches!(c, '0'..='9' | 'a'..='f'),
    trim = false,
);

impl RefreshToken {
    /// A new token of 32 bytes from the OS's random source.
    fn generate() -> Self {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).expect("the OS gives random bytes");
        let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        Self::new(hex).expect("64 lowercase hex characters make a refresh token")
    }
}

/// The SHA-256 of a [`RefreshToken`], which the store keeps in its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TokenHash([u8; 32]);

impl TokenHash {
    /// The hash of `token`.
    pub fn of(token: &RefreshToken) -> Self {
        Self(Sha256::digest(token.expose().as_bytes()).into())
    }

    /// The hash's bytes, as a store keeps them.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

uima_core::duration!(
    /// How long a sign-in lasts without a refresh, within
    /// [`RefreshIdleTtl::MIN`]`..=`[`RefreshIdleTtl::MAX`], a minute to a year.
    pub RefreshIdleTtl, range = Duration::from_secs(60)..=Duration::from_secs(365 * 24 * 60 * 60)
);

uima_core::duration!(
    /// How long after a token was traded that it is taken again, within
    /// [`RefreshGrace::MIN`]`..=`[`RefreshGrace::MAX`], none to a minute.
    ///
    /// A longer one lets a stolen token traded within it go unnoticed.
    pub RefreshGrace, range = Duration::ZERO..=Duration::from_secs(60)
);

impl RefreshGrace {
    /// No grace, so a token traded in is never taken again.
    pub const ZERO: Self = Self::MIN;
    /// The grace of a policy not given one, 10 seconds.
    pub const DEFAULT: Self = Self::from_secs(10);
}

uima_core::duration!(
    /// How long a sign-in lasts however often it is refreshed, within
    /// [`RefreshMaxTtl::MIN`]`..=`[`RefreshMaxTtl::MAX`], a minute to a year.
    pub RefreshMaxTtl, range = Duration::from_secs(60)..=Duration::from_secs(365 * 24 * 60 * 60)
);

/// The subject kept for a family, which was a `T` when kept.
fn parse_subject<T: FromStr>(subject: &str) -> Result<T, Failure> {
    subject.parse().map_err(|_| subject_unparsed())
}

/// The failure of a subject whose text doesn't parse back to it.
fn subject_unparsed() -> Failure {
    Failure::new(
        FailureKind::Other,
        anyhow!("a sign-in's subject doesn't parse back from its text"),
    )
}

/// When a sign-in expires, at the earlier of its idle and its max expiry, or at its
/// idle expiry without a max.
fn ends_at(idle_expires_at: Timestamp, expires_at: Option<Timestamp>) -> Timestamp {
    expires_at.map_or(idle_expires_at, |expires_at| {
        idle_expires_at.min(expires_at)
    })
}

/// What a refresh does with the token traded in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Judged {
    /// The family expired.
    Invalid,
    /// Spent before, so the refresh revokes the family.
    Reused,
    /// The newest, so the refresh moves the family to the next generation.
    Rotate,
    /// Spent just before the newest within the grace, so the refresh adds a token to
    /// the newest generation.
    Again,
}

/// What a refresh at `now` does with the token `found`, taking one spent just
/// before the newest for `grace` after it was traded.
fn judge(found: &Found, now: Timestamp, grace: Duration) -> Judged {
    let family = &found.family;
    if now >= ends_at(family.idle_expires_at, family.expires_at) {
        return Judged::Invalid;
    }
    if found.generation == family.generation {
        return Judged::Rotate;
    }
    // A zero grace takes nothing again, even at a `now` before the rotation, as from a node whose
    // clock is behind.
    if !grace.is_zero()
        && found.generation.checked_add(1) == Some(family.generation)
        && now < family.rotated_at + grace
    {
        return Judged::Again;
    }
    Judged::Reused
}

/// `next` and when its sign-in expires, once written.
fn written_then(
    written: Written,
    next: RefreshToken,
    expires_at: Timestamp,
) -> Option<(RefreshToken, Timestamp)> {
    (written == Written::Done).then_some((next, expires_at))
}
