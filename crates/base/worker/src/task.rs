//! [`TaskJob`], a [`Job`] that runs the due tasks of one kind from a [`TaskStore`].

use std::future::Future;
use std::num::{NonZeroU32, NonZeroUsize};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use tokio::task::JoinSet;
use tracing::{error, warn};
use uima_cancel::CancelToken;
use uima_core::{Failure, FailureKind, PortError, PortResult};
use uima_metrics::{Gauge, metrics};
use uima_queue::{Claim, ClaimedTask, Task, TaskKind, TaskStore, Written};

use crate::Job;
use crate::periodic::panic_error;

#[cfg(test)]
mod tests;

/// How long past a run's timeout its claim lasts, for writing what came of it.
const LEASE_MARGIN: Duration = Duration::from_secs(30);
/// The delay before a task's second attempt, which doubles with each attempt after.
const FIRST_DELAY: Duration = Duration::from_secs(30);
/// The longest a task waits for its next attempt, unless the error asks for longer.
const LONGEST_DELAY: Duration = Duration::from_secs(60 * 60);

/// Runs the tasks of one kind, its [`Task`].
pub trait TaskHandler: Send + Sync + 'static {
    type Task: Task;

    /// Runs `task`.
    ///
    /// An error retries the task, after the wait a [`Failure`] in it asks for, as a
    /// [`PortError`] or anywhere in its chain. A task can run again after it succeeded, so running
    /// it twice must do no harm.
    fn handle(&self, task: Self::Task) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// How a [`TaskJob`] runs its tasks.
#[derive(Debug, Clone, Copy)]
pub struct TaskConfig {
    /// How many times a task runs before it is given up.
    pub max_attempts: NonZeroU32,
    /// How long a run may take, after which it is dropped and counts as failed.
    pub timeout: Duration,
    /// How many tasks run at once on an instance.
    pub concurrency: NonZeroUsize,
}

/// The metrics of a [`TaskJob`]'s tasks, with their kind as their `task_kind` label, from the
/// store at the end of each run.
#[metrics(labels(task_kind: &str))]
pub struct TaskMetrics {
    /// Tasks to do, claimed ones and those waiting to be retried included.
    #[metric(name = "task_queue_pending_tasks")]
    pending: Gauge,

    /// How long ago the oldest pending task was added, in seconds, 0 when none is.
    #[metric(name = "task_queue_oldest_pending_age_seconds")]
    oldest_pending_age: Gauge,

    /// Tasks given up.
    #[metric(name = "task_queue_given_up_tasks")]
    given_up: Gauge,
}

/// A [`Job`] that runs the due tasks of its [`TaskHandler`]'s kind, for a runner such as
/// [`periodic::Runner`](crate::periodic::Runner). Its name is the kind.
///
/// ```
/// use std::num::{NonZeroU32, NonZeroUsize};
/// use std::time::Duration;
///
/// use serde::{Deserialize, Serialize};
/// use uima_queue::{Task, TaskKind, TaskStore};
/// use uima_subsystem::Subsystem;
/// use uima_worker::periodic::{Behavior, Config, FirstRun, Period, Runner};
/// use uima_worker::{TaskConfig, TaskHandler, TaskJob};
///
/// #[derive(Serialize, Deserialize)]
/// struct DeleteFile {
///     key: String,
/// }
///
/// impl Task for DeleteFile {
///     const KIND: TaskKind = TaskKind::from_static("delete-file");
/// }
///
/// struct DeleteFiles;
///
/// impl TaskHandler for DeleteFiles {
///     type Task = DeleteFile;
///
///     async fn handle(&self, task: DeleteFile) -> anyhow::Result<()> {
///         Ok(())
///     }
/// }
///
/// fn delete_files(store: impl TaskStore) -> impl Subsystem {
///     let config = TaskConfig {
///         max_attempts: NonZeroU32::new(10).unwrap(),
///         timeout: Duration::from_secs(60),
///         concurrency: NonZeroUsize::new(4).unwrap(),
///     };
///     let every = Config {
///         behavior: Behavior::AfterEnd { every: Period::from_secs(5) },
///         first_run: FirstRun::Immediately,
///     };
///     Runner::new(TaskJob::new(store, DeleteFiles, config), every)
/// }
/// ```
///
/// Each run claims tasks while it has room for them and runs them, each on its own tokio task,
/// until none is due. A task that succeeds is completed. One that fails, times out or panics is
/// retried, and given up with an error log after its last attempt. Its first retry is 15 to 30
/// seconds later, the delay doubling with each attempt up to an hour, unless the error asks for
/// another wait. A task that can't be read as its kind fails too, with an error log that leaves its
/// payload out. One claimed past its last attempt, as when the instances running it keep stopping
/// during its run, is given up without running.
///
/// Once cancelled, it claims no more and ends when the tasks it runs do, at most
/// [`TaskConfig::timeout`] later. A task whose run is dropped, as when the process stops, runs
/// again once its claim ends, 30 seconds past its timeout.
///
/// A run fails when a claim does, after the tasks it runs end, unless the claim lost to another
/// one, which the next run tries again.
pub struct TaskJob<S, H> {
    store: S,
    handler: Arc<H>,
    config: TaskConfig,
}

impl<S: TaskStore, H: TaskHandler> TaskJob<S, H> {
    /// A job running the tasks of `handler` from `store`, on `config`.
    pub fn new(store: S, handler: H, config: TaskConfig) -> Self {
        Self {
            store,
            handler: Arc::new(handler),
            config,
        }
    }
}

impl<S: TaskStore, H: TaskHandler> Job for TaskJob<S, H> {
    fn name(&self) -> &str {
        H::Task::KIND.as_str()
    }

    async fn run_once(&mut self, cancel: &CancelToken) -> anyhow::Result<()> {
        let kind = H::Task::KIND;
        let lease = self.config.timeout.saturating_add(LEASE_MARGIN);
        let mut running = JoinSet::new();
        let mut claiming = true;
        let mut claim_failed = None;

        loop {
            let room = self.config.concurrency.get() - running.len();
            if claiming && room > 0 && !cancel.is_cancelled() {
                let limit = u32::try_from(room).unwrap_or(u32::MAX);
                match self.store.claim(kind, limit, lease).await {
                    Ok(claimed) => {
                        // Fewer than it had room for, so none is left due.
                        claiming = claimed.len() == limit as usize;
                        for task in claimed {
                            self.start(&mut running, task).await;
                        }
                    }
                    Err(error) => {
                        claiming = false;
                        claim_failed = Some(error);
                    }
                }
                continue;
            }
            match running.join_next().await {
                Some(Ok((claim, ran))) => self.finish(claim, ran).await,
                // Its task was aborted, as the runtime is shutting down.
                Some(Err(_)) => {}
                None => break,
            }
        }

        self.record_stats().await;
        match claim_failed {
            Some(PortError::Failed(failure)) if failure.kind() == FailureKind::Conflict => Ok(()),
            Some(error) => {
                Err(anyhow::Error::from(error)
                    .context(format!("failed to claim tasks of kind {kind}")))
            }
            None => Ok(()),
        }
    }
}

/// How a task's run ended: its result, `None` when it timed out, or its panic as an error.
type Ran = Result<Option<anyhow::Result<()>>, anyhow::Error>;

impl<S: TaskStore, H: TaskHandler> TaskJob<S, H> {
    /// Starts running `task` in `running`, or settles it at once when it can't run.
    async fn start(&self, running: &mut JoinSet<(Claim, Ran)>, task: ClaimedTask) {
        let ClaimedTask { claim, payload } = task;
        if claim.attempt > self.config.max_attempts.get() {
            let (task_kind, task_id, attempt) = fields(H::Task::KIND, &claim);
            error!(
                task_kind,
                task_id, attempt, "task given up, as its last attempt never ended"
            );
            let given_up = self.store.give_up(&claim).await;
            check_written(H::Task::KIND, &claim, "give up", given_up);
            return;
        }
        let task = match payload.read::<H::Task>() {
            Ok(task) => task,
            Err(unreadable) => {
                self.fail(claim, Failed::Unreadable(unreadable.into()))
                    .await;
                return;
            }
        };

        let handler = Arc::clone(&self.handler);
        let timeout = self.config.timeout;
        running.spawn(async move {
            // Called inside the caught future, so a panic before `handle` gives its future is
            // caught too.
            let ran = AssertUnwindSafe(async {
                tokio::time::timeout(timeout, handler.handle(task))
                    .await
                    .ok()
            })
            .catch_unwind()
            .await
            .map_err(panic_error);
            (claim, ran)
        });
    }

    /// Writes what came of the run of the task of `claim`.
    async fn finish(&self, claim: Claim, ran: Ran) {
        let failed = match ran {
            Ok(Some(Ok(()))) => {
                let completed = self.store.complete(&claim).await;
                check_written(H::Task::KIND, &claim, "complete", completed);
                return;
            }
            Ok(Some(Err(error))) => Failed::Error(error),
            Ok(None) => Failed::Error(anyhow::anyhow!("timed out after {:?}", self.config.timeout)),
            Err(panic) => Failed::Panicked(panic),
        };
        self.fail(claim, failed).await;
    }

    /// Retries the task of `claim`, or gives it up after its last attempt.
    async fn fail(&self, claim: Claim, failed: Failed) {
        let (task_kind, task_id, attempt) = fields(H::Task::KIND, &claim);
        let (error, bug) = match failed {
            Failed::Error(error) => (error, false),
            Failed::Panicked(error) | Failed::Unreadable(error) => (error, true),
        };

        if attempt >= self.config.max_attempts.get() {
            error!(
                task_kind,
                task_id,
                attempt,
                error = &*error,
                "task given up after its last attempt"
            );
            let given_up = self.store.give_up(&claim).await;
            check_written(H::Task::KIND, &claim, "give up", given_up);
            return;
        }

        let delay = asked_wait(&error).unwrap_or_else(|| backoff(&claim));
        if bug {
            error!(task_kind, task_id, attempt, error = &*error, retry_in = ?delay, "task failed");
        } else {
            warn!(task_kind, task_id, attempt, error = &*error, retry_in = ?delay, "task failed");
        }
        let retried = self.store.retry(&claim, delay).await;
        check_written(H::Task::KIND, &claim, "retry", retried);
    }

    /// Sets the [`TaskMetrics`] from the store's stats.
    async fn record_stats(&self) {
        let kind = H::Task::KIND;
        let stats = match self.store.stats(kind).await {
            Ok(stats) => stats,
            Err(error) => {
                let error = anyhow::Error::from(error);
                warn!(
                    task_kind = kind.as_str(),
                    error = &*error,
                    "failed to read the task stats"
                );
                return;
            }
        };
        let metrics = TaskMetrics::with(kind.as_str());
        metrics.pending().set(stats.pending as f64);
        let oldest = stats.oldest_age.unwrap_or_default();
        metrics.oldest_pending_age().set(oldest.as_secs_f64());
        metrics.given_up().set(stats.given_up as f64);
    }
}

/// Why a task's run failed.
enum Failed {
    Error(anyhow::Error),
    Panicked(anyhow::Error),
    Unreadable(anyhow::Error),
}

/// The log fields of the task of `claim`, of kind `kind`.
fn fields(kind: TaskKind, claim: &Claim) -> (&'static str, i64, u32) {
    (kind.as_str(), claim.id.get(), claim.attempt)
}

/// Logs a write to the task of `claim`, of kind `kind`, that wasn't made.
fn check_written(kind: TaskKind, claim: &Claim, write: &str, written: PortResult<Written>) {
    let (task_kind, task_id, attempt) = fields(kind, claim);
    match written {
        Ok(Written::Done) => {}
        Ok(Written::LostClaim) => {
            warn!(
                task_kind,
                task_id, attempt, "failed to {write} a task, as its claim was lost"
            );
        }
        Err(error) => {
            let error = anyhow::Error::from(error);
            warn!(
                task_kind,
                task_id,
                attempt,
                error = &*error,
                "failed to {write} a task"
            );
        }
    }
}

/// The wait a [`Failure`] in `error` asks for, if any.
fn asked_wait(error: &anyhow::Error) -> Option<Duration> {
    error.chain().find_map(|cause| {
        if let Some(failure) = cause.downcast_ref::<Failure>() {
            return failure.retry_after();
        }
        match cause.downcast_ref::<PortError<!>>() {
            Some(PortError::Failed(failure)) => failure.retry_after(),
            _ => None,
        }
    })
}

/// The delay before the attempt after `claim`'s, between half and all of [`FIRST_DELAY`]
/// doubled for each attempt before, up to [`LONGEST_DELAY`]. Where in that range is set by the
/// task and attempt, so tasks failing together are retried apart.
fn backoff(claim: &Claim) -> Duration {
    let doublings = claim.attempt.saturating_sub(1).min(31);
    let full = FIRST_DELAY
        .saturating_mul(1 << doublings)
        .min(LONGEST_DELAY);
    full.mul_f64(0.5 + 0.5 * spread(claim))
}

/// A number in `0.0..1.0` that looks random, the same for the same task and attempt.
fn spread(claim: &Claim) -> f64 {
    // SplitMix64's finalizer.
    let mut x = claim.id.get().cast_unsigned() ^ (u64::from(claim.attempt) << 40);
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    // The top 53 bits, as many as an `f64` holds exactly.
    (x >> 11) as f64 / (1_u64 << 53) as f64
}
