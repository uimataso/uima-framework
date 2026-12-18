//! [`RefreshTokenStore`], the store a service's sign-ins and their refresh tokens
//! are kept in.

use std::future::Future;

use uima_core::PortResult;
use uima_time::jiff::Timestamp;

use super::{FamilyUid, Subject, TokenHash};

#[cfg(feature = "testing")]
pub mod contract;

/// The store sign-ins are kept in, such as a database table, each as a family of
/// the refresh tokens rotated from its first.
///
/// [`RefreshTokenManager`](super::RefreshTokenManager) calls it and decides whether
/// a token refreshes; the store keeps the families and writes a rotation only from
/// the generation it was found at, so of two refreshes at once only one rotates. It
/// keeps every time to the microsecond, and a revoked family no longer.
pub trait RefreshTokenStore: Send + Sync {
    /// Keeps a new family, with `token` as its generation 0.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Failed`](uima_core::PortError::Failed) when the store
    /// can't be reached or refuses the operation.
    fn create(
        &self,
        family: &NewFamily,
        token: &TokenHash,
    ) -> impl Future<Output = PortResult<()>> + Send;

    /// The family `token` belongs to, and the generation it was issued at, or `None`
    /// for a token it doesn't know.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Failed`](uima_core::PortError::Failed) when the store
    /// can't be reached, refuses the operation, or holds a row it can't read back.
    fn find(&self, token: &TokenHash) -> impl Future<Output = PortResult<Option<Found>>> + Send;

    /// Moves the family to the generation after `rotation.from`, as of `rotation.at`,
    /// with `rotation.token` as a token of it.
    ///
    /// The family's earlier tokens stay, each at its own generation.
    ///
    /// Writes nothing and gives [`Written::Stale`] when the family is at another
    /// generation or is gone.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Failed`](uima_core::PortError::Failed) when the store
    /// can't be reached or refuses the operation.
    fn rotate(&self, rotation: &Rotation) -> impl Future<Output = PortResult<Written>> + Send;

    /// Adds `token` to the family's `generation`, beside the token issued at it
    /// already.
    ///
    /// Writes nothing and gives [`Written::Stale`] when the family is at another
    /// generation or is gone.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Failed`](uima_core::PortError::Failed) when the store
    /// can't be reached or refuses the operation.
    fn add(
        &self,
        family: FamilyUid,
        generation: u32,
        token: &TokenHash,
    ) -> impl Future<Output = PortResult<Written>> + Send;

    /// Deletes the family with its tokens, unless it is gone already.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Failed`](uima_core::PortError::Failed) when the store
    /// can't be reached or refuses the operation.
    fn revoke(&self, family: FamilyUid) -> impl Future<Output = PortResult<()>> + Send;

    /// Deletes each of `subject`'s families with their tokens.
    ///
    /// Gives how many it deleted.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Failed`](uima_core::PortError::Failed) when the store
    /// can't be reached or refuses the operation.
    fn revoke_subject(&self, subject: &Subject) -> impl Future<Output = PortResult<u64>> + Send;

    /// Deletes a batch of the families that expired at or before `now`, with their
    /// tokens, small enough for a service that is stopping to wait for.
    ///
    /// Gives how many it deleted, 0 only once none is left.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Failed`](uima_core::PortError::Failed) when the store
    /// can't be reached or refuses the operation.
    fn purge(&self, now: Timestamp) -> impl Future<Output = PortResult<u64>> + Send;
}

/// A sign-in to keep, at generation 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFamily {
    pub uid: FamilyUid,
    /// Who signed in, such as the user's id.
    pub subject: Subject,
    pub created_at: Timestamp,
    /// When it expires unless refreshed before.
    pub idle_expires_at: Timestamp,
    /// When it expires however often it is refreshed, `None` for never.
    pub expires_at: Option<Timestamp>,
}

/// A sign-in as the store keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Family {
    pub uid: FamilyUid,
    pub subject: Subject,
    /// The generation of its newest tokens, 0 until its first rotation.
    pub generation: u32,
    /// When it last rotated, or was created when it hasn't.
    pub rotated_at: Timestamp,
    pub idle_expires_at: Timestamp,
    pub expires_at: Option<Timestamp>,
}

/// What [`RefreshTokenStore::find`] found, the token's family and the generation it
/// was issued at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub family: Family,
    pub generation: u32,
}

/// A family's move to the generation after `from`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rotation {
    pub family: FamilyUid,
    pub from: u32,
    /// The first token of the next generation.
    pub token: TokenHash,
    /// Its new `rotated_at`.
    pub at: Timestamp,
    /// Its new `idle_expires_at`.
    pub idle_expires_at: Timestamp,
}

/// Whether [`RefreshTokenStore::rotate`] or [`RefreshTokenStore::add`] wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    Done,
    /// The family moved on or is gone since it was found.
    ///
    /// Nothing was written.
    Stale,
}
