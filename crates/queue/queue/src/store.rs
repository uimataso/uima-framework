//! [`TaskStore`], the store tasks are kept in.

use std::error::Error;
use std::future::Future;
use std::time::Duration;

use uima_core::PortResult;

use crate::{Payload, TaskKind};

#[cfg(feature = "testing")]
pub mod contract;

/// The most characters of an error a store keeps, as [`error_text`] cuts it.
pub const ERROR_LEN: usize = 2048;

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
    /// # Errors
    ///
    /// Fails with [`PortError::Failed`](uima_core::PortError::Failed) when the store
    /// can't be reached, refuses the operation, or holds a row it can't read back. If
    /// this call fails or its future is dropped, the store may still have taken them,
    /// which then wait for the lease to end.
    fn claim(
        &self,
        kind: TaskKind,
        limit: u32,
        lease: Duration,
    ) -> impl Future<Output = PortResult<Vec<ClaimedTask>>> + Send;

    /// Deletes a task that is done.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Failed`](uima_core::PortError::Failed) when the store
    /// can't be reached or refuses the operation.
    fn complete(&self, claim: &Claim) -> impl Future<Output = PortResult<Written>> + Send;

    /// Makes a task due again after `delay`, keeping `error`, what it failed with, in
    /// place of the one before, as [`error_text`] gives it.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Failed`](uima_core::PortError::Failed) when the store
    /// can't be reached or refuses the operation.
    fn retry(
        &self,
        claim: &Claim,
        delay: Duration,
        error: &(dyn Error + Send + Sync),
    ) -> impl Future<Output = PortResult<Written>> + Send;

    /// Keeps a task that no claim takes any more, for someone to look into, with
    /// `error`, what it failed with last, as [`error_text`] gives it.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Failed`](uima_core::PortError::Failed) when the store
    /// can't be reached or refuses the operation.
    fn give_up(
        &self,
        claim: &Claim,
        error: &(dyn Error + Send + Sync),
    ) -> impl Future<Output = PortResult<Written>> + Send;

    /// What the store keeps of `kind` now.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Failed`](uima_core::PortError::Failed) when the store
    /// can't be reached or refuses the operation.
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
    /// Tasks to do, claimed ones, those waiting to be retried and those not due yet
    /// included.
    pub pending: u64,
    /// How long the task due longest ago has waited since it came due, `None` when no
    /// task is due.
    ///
    /// This is how far behind the workers are. A claimed task isn't due until its lease
    /// ends, and a task to retry or added with a delay isn't due until its time comes.
    /// A task added in a transaction is due from when it was added, not from when the
    /// transaction commits, so a long transaction shows as lag once it commits.
    pub lag: Option<Duration>,
    /// Tasks given up.
    pub given_up: u64,
}

/// `error` and its causes, joined by `: `, as a store keeps it for a task.
///
/// Without NULs, which some databases' text can't hold, so every store keeps the
/// same text, and cut to [`ERROR_LEN`] characters, the last of them a `…` when cut.
#[expect(
    clippy::missing_panics_doc,
    reason = "U-DOC-SECTIONS: it cuts only a text longer than ERROR_LEN, so only a bug can panic"
)]
pub fn error_text(error: &dyn Error) -> String {
    let mut chain = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        chain.push_str(": ");
        chain.push_str(&error.to_string());
        cause = error.source();
    }

    let mut text: String = chain.chars().filter(|&c| c != '\0').collect();
    if text.chars().nth(ERROR_LEN).is_some() {
        let (end, _) = text
            .char_indices()
            .nth(ERROR_LEN - 1)
            .expect("it is longer");
        text.truncate(end);
        text.push('…');
    }
    text
}

#[cfg(test)]
mod tests {
    use uima_testing::check;

    use super::*;

    #[test]
    fn an_error_s_text_is_its_chain_without_nuls() {
        let error = anyhow::Error::new(std::io::Error::other("refused\0"))
            .context("failed to send")
            .context("failed to notify");
        check!(error_text(&*error) == "failed to notify: failed to send: refused");
    }

    #[test]
    fn an_error_s_text_is_cut_to_its_most_characters() {
        let text = |error: String| error_text(&std::io::Error::other(error));

        check!(text("檔".repeat(ERROR_LEN)) == "檔".repeat(ERROR_LEN));
        let cut = text("檔".repeat(ERROR_LEN + 1));
        check!(cut == format!("{}…", "檔".repeat(ERROR_LEN - 1)));
        check!(cut.chars().count() == ERROR_LEN);
        // NULs don't count.
        let nuls = format!("{}{}", "\0".repeat(10), "a".repeat(ERROR_LEN));
        check!(text(nuls) == "a".repeat(ERROR_LEN));
    }
}
