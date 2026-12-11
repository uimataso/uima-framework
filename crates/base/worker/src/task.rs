//! [`TaskJob`], a [`Job`] that runs the due tasks of one kind from a [`TaskStore`].

use std::future::Future;
use std::num::{NonZeroU32, NonZeroUsize};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use tokio::task::JoinSet;
use tokio::time::Instant;
use tracing::{debug, error, warn};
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
/// How long a run claims tasks, so on a busy queue it still ends, with its metrics.
const CLAIM_FOR: Duration = Duration::from_secs(60);
/// The longest delay before a task's second attempt, which doubles with each attempt after.
const FIRST_DELAY: Duration = Duration::from_secs(30);
/// The longest delay before any attempt.
const LONGEST_DELAY: Duration = Duration::from_secs(60 * 60);

/// Runs the tasks of one kind.
pub trait TaskHandler: Send + Sync + 'static {
    type Task: Task;

    /// Runs `task`.
    ///
    /// An error retries the task, after the wait a [`Failure`] in its chain asks for. `?` keeps
    /// the wait of a port without a contract error. Turn another port's error into a [`Failure`]
    /// with [`failure_context`](uima_core::FailureContext::failure_context) to keep it.
    ///
    /// A task can run again after it succeeded, so running it twice must do no harm.
    fn handle(&self, task: Self::Task) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// How a [`TaskJob`] runs its tasks.
#[derive(Debug, Clone, Copy)]
pub struct TaskConfig {
    /// How many times a task runs before it is given up.
    pub max_attempts: NonZeroU32,
    /// How long a run may take, after which it is dropped and counts as failed.
    pub timeout: TaskTimeout,
    /// How many tasks the job runs at once.
    pub concurrency: NonZeroUsize,
}

uima_core::duration!(
    /// How long a task's run may take, from a second to a day.
    pub TaskTimeout, range = Duration::from_secs(1)..=Duration::from_secs(24 * 60 * 60)
);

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
///
/// use serde::{Deserialize, Serialize};
/// use uima_queue::{Task, TaskKind, TaskStore};
/// use uima_subsystem::Subsystem;
/// use uima_worker::periodic::{Behavior, Config, FirstRun, Period, Runner};
/// use uima_worker::{TaskConfig, TaskHandler, TaskJob, TaskTimeout};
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
///         timeout: TaskTimeout::from_secs(60),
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
/// Each run claims the tasks that are due while it has room for them, for up to a minute, and
/// ends when the tasks it claimed do. Each task runs on its own tokio task. One that succeeds is
/// completed. One that fails, times out or panics is retried, and given up with an error log after
/// its last attempt. Its first retry is 15 to 30 seconds later, the delay doubling with each
/// attempt up to an hour, unless the error asks for another wait. A task that can't be read as its
/// kind fails too, with an error log that leaves its payload out. One claimed past its last
/// attempt, as when the instances running it keep stopping during its run, is given up without
/// running.
///
/// Once cancelled, it claims no more and ends when the tasks it runs do, at most 30 seconds past
/// [`TaskConfig::timeout`]. A task whose run is dropped, as when the process stops, runs again
/// once its claim ends, its timeout plus 30 seconds after it was claimed.
///
/// A run fails when a claim does, after the tasks it runs end, unless the claim lost to another
/// one, which the next run tries again.
pub struct TaskJob<S, H> {
    shared: Arc<Shared<S, H>>,
}

impl<S: TaskStore, H: TaskHandler> TaskJob<S, H> {
    /// A job running the tasks of `handler` from `store`, on `config`.
    pub fn new(store: S, handler: H, config: TaskConfig) -> Self {
        let shared = Shared {
            store,
            handler,
            config,
        };
        Self {
            shared: Arc::new(shared),
        }
    }
}

impl<S: TaskStore, H: TaskHandler> Job for TaskJob<S, H> {
    fn name(&self) -> &str {
        H::Task::KIND.as_str()
    }

    async fn run_once(&mut self, cancel: &CancelToken) -> anyhow::Result<()> {
        let kind = H::Task::KIND;
        let config = self.shared.config;
        let lease = config.timeout.get() + LEASE_MARGIN;
        let started = Instant::now();
        let mut running = JoinSet::new();
        let mut claiming = true;
        let mut claim_failed = None;

        loop {
            let room = config.concurrency.get() - running.len();
            claiming &= !cancel.is_cancelled() && started.elapsed() < CLAIM_FOR;
            if claiming && room > 0 {
                let limit = u32::try_from(room).unwrap_or(u32::MAX);
                match self.shared.store.claim(kind, limit, lease).await {
                    Ok(claimed) => {
                        // Fewer than it had room for, so none was left due.
                        claiming = claimed.len() == limit as usize;
                        for task in claimed {
                            running.spawn(Arc::clone(&self.shared).settle(task));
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
                Some(Err(error)) if error.is_panic() => {
                    let error = panic_error(error.into_panic());
                    error!(
                        task_kind = kind.as_str(),
                        error = &*error,
                        "settling a task panicked"
                    );
                }
                // Cancelled, which happens only once the runtime is shutting down.
                Some(_) => {}
                None => break,
            }
        }

        self.shared.record_stats().await;
        match claim_failed {
            Some(PortError::Failed(failure)) if failure.kind() == FailureKind::Conflict => {
                let error = anyhow::Error::from(failure);
                debug!(
                    task_kind = kind.as_str(),
                    error = &*error,
                    "claim lost to another, left to the next run"
                );
                Ok(())
            }
            Some(error) => {
                Err(anyhow::Error::from(error)
                    .context(format!("failed to claim tasks of kind {kind}")))
            }
            None => Ok(()),
        }
    }
}

/// What each of a [`TaskJob`]'s tasks runs with.
struct Shared<S, H> {
    store: S,
    handler: H,
    config: TaskConfig,
}

impl<S: TaskStore, H: TaskHandler> Shared<S, H> {
    /// Runs `task` and writes what came of it, or settles it without running when it can't run.
    async fn settle(self: Arc<Self>, task: ClaimedTask) {
        let ClaimedTask { claim, payload } = task;
        if claim.attempt > self.config.max_attempts.get() {
            let (task_kind, task_id, attempt) = fields(H::Task::KIND, &claim);
            error!(
                task_kind,
                task_id, attempt, "task given up, as its last attempt never ended"
            );
            self.write(&claim, Write::GiveUp).await;
            return;
        }
        // The task's `Deserialize` may panic too.
        let read = std::panic::catch_unwind(AssertUnwindSafe(|| payload.read::<H::Task>()));
        let task = match read {
            Ok(Ok(task)) => task,
            Ok(Err(unreadable)) => {
                self.fail(claim, Failed::Unreadable(unreadable.into()))
                    .await;
                return;
            }
            Err(panic) => {
                self.fail(claim, Failed::Panicked(panic_error(panic))).await;
                return;
            }
        };

        let timeout = self.config.timeout.get();
        // Called inside the caught future, so a panic before `handle` gives its future is caught
        // too.
        let ran = AssertUnwindSafe(async {
            tokio::time::timeout(timeout, self.handler.handle(task)).await
        })
        .catch_unwind()
        .await;
        let failed = match ran {
            Ok(Ok(Ok(()))) => {
                self.write(&claim, Write::Complete).await;
                return;
            }
            Ok(Ok(Err(error))) => Failed::Error(error),
            Ok(Err(_)) => Failed::Error(anyhow::anyhow!("timed out after {timeout:?}")),
            Err(panic) => Failed::Panicked(panic_error(panic)),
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
            self.write(&claim, Write::GiveUp).await;
            return;
        }

        let delay = asked_wait(&error).unwrap_or_else(|| backoff(&claim));
        if bug {
            error!(task_kind, task_id, attempt, error = &*error, retry_in = ?delay, "task failed");
        } else {
            warn!(task_kind, task_id, attempt, error = &*error, retry_in = ?delay, "task failed");
        }
        self.write(&claim, Write::Retry(delay)).await;
    }

    /// Makes `write` to the task of `claim` within the claim's margin, and logs it when it isn't
    /// made.
    async fn write(&self, claim: &Claim, write: Write) {
        let store = &self.store;
        let (what, written) = match write {
            Write::Complete => ("complete", in_time(store.complete(claim)).await),
            Write::Retry(delay) => ("retry", in_time(store.retry(claim, delay)).await),
            Write::GiveUp => ("give up", in_time(store.give_up(claim)).await),
        };
        let (task_kind, task_id, attempt) = fields(H::Task::KIND, claim);
        match written {
            Some(Ok(Written::Done)) => {}
            Some(Ok(Written::LostClaim)) => {
                warn!(
                    task_kind,
                    task_id, attempt, "failed to {what} a task, as its claim was lost"
                );
            }
            Some(Err(error)) => {
                let error = anyhow::Error::from(error);
                warn!(
                    task_kind,
                    task_id,
                    attempt,
                    error = &*error,
                    "failed to {what} a task"
                );
            }
            None => {
                warn!(
                    task_kind,
                    task_id, attempt, "failed to {what} a task in time"
                );
            }
        }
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

/// The log fields of the task of `claim`, of kind `kind`.
fn fields(kind: TaskKind, claim: &Claim) -> (&'static str, i64, u32) {
    (kind.as_str(), claim.id.get(), claim.attempt)
}

/// A write to a claimed task.
enum Write {
    Complete,
    Retry(Duration),
    GiveUp,
}

/// Why a task's run failed.
enum Failed {
    Error(anyhow::Error),
    Panicked(anyhow::Error),
    Unreadable(anyhow::Error),
}

/// The wait a [`Failure`] in `error` asks for, unless it is zero.
fn asked_wait(error: &anyhow::Error) -> Option<Duration> {
    let asked = error.chain().find_map(|cause| {
        if let Some(failure) = cause.downcast_ref::<Failure>() {
            return failure.retry_after();
        }
        match cause.downcast_ref::<PortError<!>>() {
            Some(PortError::Failed(failure)) => failure.retry_after(),
            _ => None,
        }
    });
    // A wait of nothing would use up every attempt at once.
    asked.filter(|asked| !asked.is_zero())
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

/// `written`, unless it outlasts the claim's margin past the run.
async fn in_time(
    written: impl Future<Output = PortResult<Written>>,
) -> Option<PortResult<Written>> {
    tokio::time::timeout(LEASE_MARGIN, written).await.ok()
}
