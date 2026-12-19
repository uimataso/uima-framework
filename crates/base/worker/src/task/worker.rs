//! [`Worker`], a [`Subsystem`] that runs the due tasks of one kind from a
//! [`TaskStore`] through a [`Handler`].

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use tokio::task::{JoinError, JoinSet};
use tokio::time::Instant;
use tracing::{debug, error, info, warn};
use uima_cancel::{CancelExt as _, CancelToken};
use uima_core::{Failure, FailureKind, PortError, PortResult};
use uima_metrics::{Gauge, metrics};
use uima_queue::{Claim, ClaimedTask, Task, TaskKind, TaskStore, Written};
use uima_subsystem::Subsystem;

use super::Handler;
use crate::panic_error;

#[cfg(test)]
mod tests;

/// How long past a task's timeout its claim lasts, for writing what came of its
/// run.
const LEASE_MARGIN: Duration = Duration::from_secs(30);
/// How long a claim may take to be answered.
const CLAIM_TIMEOUT: Duration = Duration::from_secs(30);
/// How often a worker sets its [`WorkerMetrics`] from the store's stats.
const STATS_EVERY: Duration = Duration::from_secs(60);
/// The most a task waits before its second attempt, doubling for each attempt
/// after.
const FIRST_DELAY: Duration = Duration::from_secs(30);
/// The longest backoff before any attempt, which a failure may ask to wait past.
const LONGEST_DELAY: Duration = Duration::from_secs(60 * 60);
/// The most a retry waits past the wait a [`Failure`] asks for, as a share of that
/// wait.
const ASKED_SPREAD: f64 = 0.1;

/// How a [`Worker`] runs its tasks.
#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// How many times a task runs before it is given up.
    ///
    /// A task claimed past it, as after it is lowered, is given up without running.
    pub max_attempts: MaxAttempts,
    /// How long a task's run may take from when its claim was made.
    ///
    /// A claim slow to be answered leaves the run less. After it, the run is dropped
    /// and counts as failed.
    pub timeout: Timeout,
    /// How many tasks the worker runs at once.
    ///
    /// Each task takes one of the store's connections to write what came of it, so a
    /// store with fewer makes the writes of tasks ending together wait for one.
    pub concurrency: Concurrency,
    /// How long the worker waits to look again after finding no task due.
    pub poll: Poll,
}

uima_core::number!(
    /// How many times a task runs at most, from 1 to 100.
    pub MaxAttempts, u32, range = 1..=100
);

uima_core::duration!(
    /// How long a task's run may take, from a second to a day.
    pub Timeout, range = Duration::from_secs(1)..=Duration::from_secs(24 * 60 * 60)
);

uima_core::number!(
    /// How many tasks a worker runs at once, from 1 to 1000.
    pub Concurrency, u32, range = 1..=1000
);

uima_core::duration!(
    /// How long a worker waits to look for due tasks again, from a second to an hour.
    pub Poll, range = Duration::from_secs(1)..=Duration::from_secs(60 * 60)
);

/// The metrics of a [`Worker`]'s tasks, with their kind as their `task_kind` label,
/// from the store when the worker starts and every minute after.
#[metrics(labels(task_kind: &str))]
pub struct WorkerMetrics {
    /// Tasks to do, claimed ones, those waiting to be retried and those not due yet
    /// included.
    #[metric(name = "task_queue_pending_tasks")]
    pending: Gauge,

    /// How long ago the oldest pending task was added, in seconds, 0 when none is.
    #[metric(name = "task_queue_oldest_pending_age_seconds")]
    oldest_pending_age: Gauge,

    /// Tasks given up.
    #[metric(name = "task_queue_given_up_tasks")]
    given_up: Gauge,
}

/// A [`Subsystem`] that runs the due tasks of its [`Handler`]'s kind.
///
/// Its name is the kind.
///
/// ```
/// use serde::{Deserialize, Serialize};
/// use uima_queue::{Task, TaskKind, TaskStore};
/// use uima_subsystem::Subsystem;
/// use uima_worker::task;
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
/// impl task::Handler for DeleteFiles {
///     type Task = DeleteFile;
///
///     async fn handle(&self, task: DeleteFile) -> anyhow::Result<()> {
///         Ok(())
///     }
/// }
///
/// fn delete_files(store: impl TaskStore) -> impl Subsystem {
///     let config = task::Config {
///         max_attempts: task::MaxAttempts::new(10).expect("10 is within 1 to 100"),
///         timeout: task::Timeout::from_secs(60),
///         concurrency: task::Concurrency::new(4).expect("4 is within 1 to 1000"),
///         poll: task::Poll::from_secs(5),
///     };
///     task::Worker::new(store, DeleteFiles, config)
/// }
/// ```
///
/// It claims due tasks whenever it has room for them, and looks again
/// [`Config::poll`] after finding none. Each task runs on its own tokio task, and
/// when it:
///
/// - succeeds, it is completed;
/// - fails, times out or panics, it is retried 15 to 30 seconds later, the delay
///   doubling with each attempt up to an hour, or up to a tenth past the wait its
///   error asks for when that is longer;
/// - fails its last attempt, it is given up with an error log.
///
/// A task that can't be read as its kind fails, with an error log that leaves its
/// payload out. A task claimed past its last attempt, as when the instances running
/// it keep stopping, is given up without running. A claim that fails, or isn't
/// answered within 30 seconds, is logged and made again a poll later, or sooner
/// when a task ends.
///
/// Once cancelled, it claims no more and ends when its tasks do, at most 30 seconds
/// past [`Config::timeout`]. Give its process that long to stop, as a container's
/// stop grace period, which is 10 seconds by default in Docker. A task cut off when
/// the process is killed runs again once its claim ends, or is given up when next
/// claimed if that was its last attempt. So do the tasks a claim dropped by a stop
/// or after 30 seconds may already have taken.
pub struct Worker<S, H> {
    shared: Arc<Shared<S, H>>,
}

impl<S: TaskStore, H: Handler> Worker<S, H> {
    /// A worker running the tasks of `handler` from `store`, on `config`.
    pub fn new(store: S, handler: H, config: Config) -> Self {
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

impl<S: TaskStore, H: Handler> Subsystem for Worker<S, H> {
    fn name(&self) -> &str {
        H::Task::KIND.as_str()
    }

    async fn run(self, cancel: CancelToken) -> anyhow::Result<()> {
        let task_kind = H::Task::KIND.as_str();
        let shared = self.shared;
        let mut running = JoinSet::new();
        info!(task_kind, "started");

        // Beside the claims, so a slow read holds up none.
        let stats = shared.record_stats_until(&cancel);
        let claims = shared.claim_until(&mut running, &cancel);
        tokio::join!(stats, claims);

        // Each ends by the end of its claim.
        while let Some(settled) = running.join_next().await {
            log_panic(task_kind, settled);
        }
        info!(task_kind, "stopped");
        Ok(())
    }
}

/// What a [`Worker`] and each of its tasks run with.
struct Shared<S, H> {
    store: S,
    handler: H,
    config: Config,
}

impl<S: TaskStore, H: Handler> Shared<S, H> {
    /// How long a claim lasts: the task's timeout, and the margin past it for writing
    /// what came of its run.
    fn lease(&self) -> Duration {
        self.config.timeout.get() + LEASE_MARGIN
    }

    /// Claims due tasks whenever `running` has room for them, and runs each in it,
    /// until `cancel`.
    async fn claim_until(self: &Arc<Self>, running: &mut JoinSet<()>, cancel: &CancelToken) {
        let task_kind = H::Task::KIND.as_str();
        let mut next_claim = Instant::now();
        loop {
            // Each task that ended since, as during a claim, makes room for a task that
            // came due.
            while let Some(settled) = running.try_join_next() {
                log_panic(task_kind, settled);
                next_claim = Instant::now();
            }
            if cancel.is_cancelled() {
                break;
            }
            let now = Instant::now();
            // It runs the concurrency at most, which fits a `u32`, unless a store claims
            // more than asked.
            let room = self
                .config
                .concurrency
                .get()
                .saturating_sub(running.len() as u32);
            if room > 0 && now >= next_claim {
                let claim = self.claim(room).until_cancelled(cancel);
                let Some(claimed) = claim.await else {
                    continue;
                };
                // Fewer than it had room for, so none was left due, or it failed.
                let answered = Instant::now();
                next_claim = match claimed.len() == room as usize {
                    true => answered,
                    false => answered + self.config.poll.get(),
                };
                for task in claimed {
                    running.spawn(Arc::clone(self).settle(task, now));
                }
                continue;
            }
            tokio::select! {
                () = cancel.cancelled() => {}
                Some(settled) = running.join_next() => {
                    log_panic(task_kind, settled);
                    // Its room may take a task that came due since.
                    next_claim = Instant::now();
                }
                () = tokio::time::sleep_until(next_claim), if room > 0 => {}
            }
        }
    }

    /// Claims up to `limit` due tasks for a [`lease`](Self::lease), or none when the
    /// claim fails or isn't answered within [`CLAIM_TIMEOUT`], which it logs.
    async fn claim(&self, limit: u32) -> Vec<ClaimedTask> {
        let kind = H::Task::KIND;
        let task_kind = kind.as_str();
        let claim = caught(self.store.claim(kind, limit, self.lease()));
        let Ok(claimed) = tokio::time::timeout(CLAIM_TIMEOUT, claim).await else {
            warn!(task_kind, "failed to claim tasks in time");
            return Vec::new();
        };
        let error = match claimed {
            Ok(Ok(claimed)) => return claimed,
            Ok(Err(PortError::Failed(failure))) if failure.kind() == FailureKind::Conflict => {
                let error = anyhow::Error::from(failure);
                debug!(task_kind, error = &*error, "claim lost to another");
                return Vec::new();
            }
            Ok(Err(error)) => anyhow::Error::from(error),
            Err(panic) => {
                error!(task_kind, error = &*panic, "claiming tasks panicked");
                return Vec::new();
            }
        };
        warn!(task_kind, error = &*error, "failed to claim tasks");
        Vec::new()
    }

    /// Runs `task`, claimed at `claimed`, and writes what came of it, or settles it
    /// without running when it can't run.
    ///
    /// Its run ends by its timeout from `claimed`, and its write by the end of its
    /// claim, as the store started the claim no sooner.
    async fn settle(self: Arc<Self>, task: ClaimedTask, claimed: Instant) {
        let ClaimedTask { claim, payload } = task;
        let timeout = self.config.timeout.get();
        let by = claimed + self.lease();
        if claim.attempt > self.config.max_attempts.get() {
            let (task_kind, task_id, attempt) = fields(H::Task::KIND, &claim);
            error!(
                task_kind,
                task_id, attempt, "task given up, as it was claimed past its last attempt"
            );
            let error = anyhow::anyhow!("claimed past its last attempt");
            self.write(&claim, Write::GiveUp(&error), by).await;
            return;
        }
        // The task's `Deserialize` may panic too.
        let read = std::panic::catch_unwind(AssertUnwindSafe(|| payload.read::<H::Task>()));
        let task = match read {
            Ok(Ok(task)) => task,
            Ok(Err(unreadable)) => {
                self.fail(claim, Failed::Bug(unreadable.into()), by).await;
                return;
            }
            Err(panic) => {
                self.fail(claim, Failed::Bug(panic_error(panic)), by).await;
                return;
            }
        };

        // Called inside the caught future, so a panic before `handle` gives its future is caught
        // too.
        let ran = AssertUnwindSafe(async {
            tokio::time::timeout_at(claimed + timeout, self.handler.handle(task)).await
        })
        .catch_unwind()
        .await;
        let failed = match ran {
            Ok(Ok(Ok(()))) => {
                self.write(&claim, Write::Complete, by).await;
                return;
            }
            Ok(Ok(Err(error))) => Failed::Error(error),
            Ok(Err(_)) => Failed::Error(anyhow::anyhow!("timed out {timeout:?} after its claim")),
            Err(panic) => Failed::Bug(panic_error(panic)),
        };
        self.fail(claim, failed, by).await;
    }

    /// Retries the task of `claim`, or gives it up after its last attempt, by `by`.
    async fn fail(&self, claim: Claim, failed: Failed, by: Instant) {
        let (task_kind, task_id, attempt) = fields(H::Task::KIND, &claim);
        let (error, bug) = match failed {
            Failed::Error(error) => (error, false),
            Failed::Bug(error) => (error, true),
        };

        if attempt >= self.config.max_attempts.get() {
            error!(
                task_kind,
                task_id,
                attempt,
                error = &*error,
                "task given up after its last attempt"
            );
            self.write(&claim, Write::GiveUp(&error), by).await;
            return;
        }

        let delay = retry_delay(&claim, &error);
        if bug {
            error!(task_kind, task_id, attempt, error = &*error, retry_in = ?delay, "task failed");
        } else {
            warn!(task_kind, task_id, attempt, error = &*error, retry_in = ?delay, "task failed");
        }
        self.write(&claim, Write::Retry(delay, &error), by).await;
    }

    /// Makes `write` to the task of `claim` by `by`, and logs it when it isn't made.
    async fn write(&self, claim: &Claim, write: Write<'_>, by: Instant) {
        let store = &self.store;
        let (what, written) = match write {
            Write::Complete => ("complete", in_time(by, store.complete(claim)).await),
            Write::Retry(delay, error) => (
                "retry",
                in_time(by, store.retry(claim, delay, &**error)).await,
            ),
            Write::GiveUp(error) => ("give up", in_time(by, store.give_up(claim, &**error)).await),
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

    /// Sets the [`WorkerMetrics`] from the store's stats every [`STATS_EVERY`] until
    /// `cancel`, each read within that time.
    async fn record_stats_until(&self, cancel: &CancelToken) {
        loop {
            let next = Instant::now() + STATS_EVERY;
            let read = self.record_stats(next).until_cancelled(cancel);
            let wait = tokio::time::sleep_until(next).until_cancelled(cancel);
            if read.await.is_none() || wait.await.is_none() {
                return;
            }
        }
    }

    /// Sets the [`WorkerMetrics`] from the store's stats, unless they aren't read by
    /// `by`.
    async fn record_stats(&self, by: Instant) {
        let kind = H::Task::KIND;
        let task_kind = kind.as_str();
        let read = tokio::time::timeout_at(by, caught(self.store.stats(kind))).await;
        let stats = match read {
            Ok(Ok(Ok(stats))) => stats,
            Ok(Ok(Err(error))) => {
                let error = anyhow::Error::from(error);
                warn!(task_kind, error = &*error, "failed to read the task stats");
                return;
            }
            Ok(Err(panic)) => {
                error!(
                    task_kind,
                    error = &*panic,
                    "reading the task stats panicked"
                );
                return;
            }
            Err(_) => {
                warn!(task_kind, "failed to read the task stats in time");
                return;
            }
        };
        let metrics = WorkerMetrics::with(task_kind);
        metrics.pending().set(stats.pending as f64);
        let oldest = stats.oldest_age.unwrap_or_default();
        metrics.oldest_pending_age().set(oldest.as_secs_f64());
        metrics.given_up().set(stats.given_up as f64);
    }
}

/// Logs the panic of a task's settling, if `settled` is one.
fn log_panic(task_kind: &str, settled: Result<(), JoinError>) {
    // Cancelled otherwise, which happens only once the runtime is shutting down.
    if let Err(error) = settled
        && error.is_panic()
    {
        let error = panic_error(error.into_panic());
        error!(task_kind, error = &*error, "settling a task panicked");
    }
}

/// The output of `future`, or its panic as an error.
async fn caught<T>(future: impl Future<Output = T>) -> anyhow::Result<T> {
    AssertUnwindSafe(future)
        .catch_unwind()
        .await
        .map_err(panic_error)
}

/// The log fields of the task of `claim`, of kind `kind`.
fn fields(kind: TaskKind, claim: &Claim) -> (&'static str, i64, u32) {
    (kind.as_str(), claim.id.get(), claim.attempt)
}

/// A write to a claimed task.
enum Write<'a> {
    /// Completes the task.
    Complete,
    /// Retries the task after the delay, keeping the error.
    Retry(Duration, &'a anyhow::Error),
    /// Gives the task up, keeping the error.
    GiveUp(&'a anyhow::Error),
}

/// Why a task's run failed.
enum Failed {
    /// An error the handler gave, or a timeout.
    Error(anyhow::Error),
    /// A panic or a payload that can't be read, logged as an error.
    Bug(anyhow::Error),
}

/// The delay before the attempt after `claim`'s, which failed with `error`.
///
/// It is the [`backoff`], or the wait a [`Failure`] in `error` asks for when that
/// is longer, up to [`ASKED_SPREAD`] of it longer. Where in that range is set by
/// the task and attempt, so tasks asked to wait together are retried apart.
fn retry_delay(claim: &Claim, error: &anyhow::Error) -> Duration {
    let backoff = backoff(claim);
    match asked_wait(error) {
        Some(asked) if asked > backoff => {
            asked.saturating_add(asked.mul_f64(ASKED_SPREAD * spread(claim)))
        }
        _ => backoff,
    }
}

/// The wait a [`Failure`] in `error` asks for.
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

/// The delay before the attempt after `claim`'s, between half and all of
/// [`FIRST_DELAY`] doubled for each attempt before, up to [`LONGEST_DELAY`]. Where
/// in that range is set by the task and attempt, so tasks failing together are
/// retried apart.
fn backoff(claim: &Claim) -> Duration {
    let doublings = claim.attempt.saturating_sub(1).min(31);
    let full = FIRST_DELAY
        .saturating_mul(1 << doublings)
        .min(LONGEST_DELAY);
    full.mul_f64(0.5 + 0.5 * spread(claim))
}

/// A number in `0.0..1.0` that looks random, the same for the same task and
/// attempt.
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

/// `written`, unless it isn't made by `by`.
async fn in_time(
    by: Instant,
    written: impl Future<Output = PortResult<Written>>,
) -> Option<PortResult<Written>> {
    tokio::time::timeout_at(by, written).await.ok()
}
