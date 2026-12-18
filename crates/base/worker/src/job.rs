//! A [`Job`], work a service runs over and over, and [`Measured`], which keeps its
//! metrics.

use std::future::Future;
use std::panic::AssertUnwindSafe;

use futures_util::FutureExt as _;
use uima_cancel::CancelToken;
use uima_metrics::{Counter, Gauge, LabelValue, metrics};
use uima_time::{Clock, SystemClock, TimestampExt as _};

/// A job that runs over and over, such as a cleanup, through a runner such as
/// [`periodic::Runner`](crate::periodic::Runner).
pub trait Job: Send {
    /// Names the job as `job_name` in logs and metrics.
    ///
    /// Each job in a service needs its own, non-empty name, since jobs sharing a name
    /// share their metrics.
    fn name(&self) -> &str;

    /// Runs the job once.
    ///
    /// A run that can take long checks `cancel` to stop early. It gives `Ok` once it
    /// ends cleanly, done or stopped where it is safe to. After a run panics, the next
    /// one runs on the same `self`, as the panic left it.
    ///
    /// # Errors
    ///
    /// Fails when something went wrong in the run.
    ///
    /// # Panics
    ///
    /// An implementation may panic. [`periodic::Runner`](crate::periodic::Runner)
    /// catches the panic, logs it and runs the job again when it is next due, or stops
    /// with an error when the service is stopping.
    fn run_once(&mut self, cancel: &CancelToken)
    -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// The metrics of each run of a [`Measured`] job, with the job's name as their
/// `job_name` label, as in its logs.
///
/// Times are in unix seconds.
#[metrics(labels(job_name: &str))]
pub struct JobMetrics {
    /// When the last run ended, however it ended.
    #[metric(name = "job_last_attempt_timestamp_seconds")]
    last_attempt: Gauge,

    /// When the last run that succeeded ended.
    ///
    /// Until a run succeeds, there is no value.
    #[metric(name = "job_last_success_timestamp_seconds")]
    last_success: Gauge,

    /// Runs, by how each ended, as succeeded, failed or panicked.
    #[metric(name = "job_runs_total", labels(outcome: Outcome))]
    runs: Counter,
}

/// How a run ended.
#[derive(LabelValue)]
enum Outcome {
    Succeeded,
    Failed,
    Panicked,
}

/// A [`Job`] that keeps the [`JobMetrics`] of each of its runs, reading their time
/// from `C`.
///
/// A run that panics is counted, then goes on panicking, so the runner still sees
/// the panic.
pub struct Measured<J, C = SystemClock> {
    job: J,
    clock: C,
}

impl<J: Job> Measured<J> {
    /// `job`, measured.
    pub(crate) fn new(job: J) -> Self {
        Self::on(job, SystemClock)
    }
}

impl<J: Job, C: Clock> Measured<J, C> {
    /// `job`, measured with the time from `clock`.
    pub(crate) fn on(job: J, clock: C) -> Self {
        Self { job, clock }
    }
}

impl<J: Job, C: Clock> Job for Measured<J, C> {
    fn name(&self) -> &str {
        self.job.name()
    }

    async fn run_once(&mut self, cancel: &CancelToken) -> anyhow::Result<()> {
        // Called inside the caught future, so a panic before `run_once` gives its future is caught
        // too.
        let ran = AssertUnwindSafe(async { self.job.run_once(cancel).await })
            .catch_unwind()
            .await;

        let metrics = JobMetrics::with(self.job.name());
        let ended_at = self.clock.now().unix_seconds();
        let outcome = match ran {
            Ok(Ok(())) => {
                metrics.last_success().set(ended_at);
                Outcome::Succeeded
            }
            Ok(Err(_)) => Outcome::Failed,
            Err(_) => Outcome::Panicked,
        };
        metrics.last_attempt().set(ended_at);
        metrics.runs(outcome).increment(1);

        ran.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }
}
