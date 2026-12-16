//! [`TaskStore`], the store tasks are kept in.

use std::error::Error;
use std::future::Future;
use std::time::Duration;

use uima_core::PortResult;

use crate::{Payload, TaskKind};

#[cfg(feature = "testing")]
pub mod contract;

/// The store tasks are kept in, such as a database table.
///
/// A worker calls it to run the tasks a [`TaskQueue`](crate::TaskQueue) added.
/// Times are by the store's clock, not the instance's.
pub trait TaskStore: Send + Sync + 'static {
    /// Takes up to `limit` due tasks of `kind`, counting an attempt on each.
    ///
    /// Takes those due longest first, and gives them in no set order. No other claim
    /// takes them until `lease` ends, when they are due again.
    ///
    /// If this call fails or its future is dropped, the store may still have taken
    /// them, which then wait for the lease to end.
    fn claim(
        &self,
        kind: TaskKind,
        limit: u32,
        lease: Duration,
    ) -> impl Future<Output = PortResult<Vec<ClaimedTask>>> + Send;

    /// Deletes a task that is done.
    fn complete(&self, claim: &Claim) -> impl Future<Output = PortResult<Written>> + Send;

    /// Makes a task due again after `delay`, keeping `error`, what it failed with, in
    /// place of the one before.
    fn retry(
        &self,
        claim: &Claim,
        delay: Duration,
        error: &(dyn Error + Send + Sync),
    ) -> impl Future<Output = PortResult<Written>> + Send;

    /// Keeps a task that no claim takes any more, for someone to look into, with
    /// `error`, what it failed with last.
    fn give_up(
        &self,
        claim: &Claim,
        error: &(dyn Error + Send + Sync),
    ) -> impl Future<Output = PortResult<Written>> + Send;

    /// What the store keeps of `kind` now.
    fn stats(&self, kind: TaskKind) -> impl Future<Output = PortResult<TaskStats>> + Send;
}

uima_core::number!(
    /// A task's ID in its store.
    pub TaskId, i64, range = 1..=i64::MAX
);

/// A task a worker took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedTask {
    pub claim: Claim,
    pub payload: Payload,
}

/// A worker's hold on a task, until another claim takes the task, also past the end
/// of the lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Claim {
    pub id: TaskId,
    /// How many times the task was claimed, this one included.
    pub attempt: u32,
}

/// Whether a write to a claimed task was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    Done,
    /// Nothing was written, since another claim took the task, or it is done or given
    /// up.
    LostClaim,
}

/// What a store keeps of one kind of task.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TaskStats {
    /// Tasks to do, claimed ones and those waiting to be retried included.
    pub pending: u64,
    /// How long ago the oldest pending task was added, `None` when none is.
    pub oldest_age: Option<Duration>,
    /// Tasks given up.
    pub given_up: u64,
}
