//! [`Locked`], which runs a job on one instance at a time.

use std::pin::pin;

use anyhow::Context as _;
use tracing::{debug, warn};
use uima_cancel::{CancelExt as _, CancelToken};
use uima_lock::{Lock, LockKey, TryLock, Ttl};
use uima_metrics::{Counter, LabelValue, metrics};

use crate::Job;

#[cfg(test)]
mod tests;

/// The metrics of a [`Locked`] job's lock, with the job's name as their `job_name`
/// label, as in its logs.
#[metrics(labels(job_name: &str))]
pub struct LockedMetrics {
    /// Tries to take the job's lock, by how each went, as taken, busy (held by another
    /// instance) or failed.
    #[metric(name = "job_lock_tries_total", labels(outcome: LockTry))]
    lock_tries: Counter,

    /// Runs that lost the job's lock before they ended.
    #[metric(name = "job_locks_lost_total")]
    locks_lost: Counter,
}

/// How a try to take a job's lock went.
#[derive(LabelValue)]
enum LockTry {
    Taken,
    /// Another instance holds it.
    Busy,
    Failed,
}

/// A [`Job`] that runs only when it takes the lock on its key, so of the instances
/// running it, one runs at a time.
///
/// It keeps the [`LockedMetrics`].
///
/// A run another instance holds the lock for is left to it, without running the
/// job. One whose lock can't be taken fails. The lock is kept for the run by the
/// [`LockDriver`](uima_lock::LockDriver) the service runs beside, and let go after.
/// A run that loses it, while `cancel` hasn't come, has the job cancelled and
/// fails.
pub struct Locked<J, L> {
    job: J,
    lock: L,
    key: LockKey,
    ttl: Ttl,
}

impl<J: Job, L: Lock> Locked<J, L> {
    /// `job`, run when it takes the lock on `key` from `lock` for `ttl`.
    pub(crate) fn new(job: J, lock: L, key: LockKey, ttl: Ttl) -> Self {
        Self {
            job,
            lock,
            key,
            ttl,
        }
    }
}

impl<J: Job, L: Lock> Job for Locked<J, L> {
    fn name(&self) -> &str {
        self.job.name()
    }

    async fn run_once(&mut self, cancel: &CancelToken) -> anyhow::Result<()> {
        let job_name = self.job.name().to_owned();
        let key = &self.key;
        let metrics = LockedMetrics::with(&job_name);
        let tried = |outcome| metrics.lock_tries(outcome).increment(1);

        let Some(taken) = self
            .lock
            .try_lock(key, self.ttl)
            .until_cancelled(cancel)
            .await
        else {
            return Ok(());
        };
        let guard = match taken {
            Ok(TryLock::Locked(guard)) => {
                tried(LockTry::Taken);
                guard
            }
            Ok(TryLock::Busy) => {
                tried(LockTry::Busy);
                debug!(job_name, %key, "run left to the instance holding the lock");
                return Ok(());
            }
            Err(error) => {
                tried(LockTry::Failed);
                let error = anyhow::Error::from(error);
                return Err(error.context(format!("failed to take the lock {key}")));
            }
        };

        // Its own token, so cancelling it for a lost lock doesn't stop the runner.
        let run_cancel = cancel.child();
        let mut ran = pin!(self.job.run_once(&run_cancel));
        let ran = tokio::select! {
            ran = &mut ran => ran,
            () = guard.lost().cancelled() => {
                run_cancel.cancel();
                ran.await
            }
        };

        // Lost also once the driver stops, as it does with the service, which is no lost lock.
        let lost = guard.lost().is_cancelled() && !cancel.is_cancelled();
        if let Err(error) = guard.release().await {
            let error = anyhow::Error::from(error);
            warn!(job_name, %key, error = &*error, "failed to let the lock go");
        }
        if lost {
            metrics.locks_lost().increment(1);
            let lost = format!("lost the lock {key} during the run");
            ran.context(lost.clone())?;
            return Err(anyhow::Error::msg(lost));
        }
        ran
    }
}
