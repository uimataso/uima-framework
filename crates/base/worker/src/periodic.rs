//! Running a job over and over on a schedule.
//!
//! # Metrics
//!
//! A [`Runner`] keeps the [`RunnerMetrics`], and runs its job [`Measured`], which
//! keeps the [`JobMetrics`](crate::JobMetrics) of each run.

use std::any::Any;
use std::panic::AssertUnwindSafe;
use std::time::Duration;

use futures_util::FutureExt as _;
use tokio::time::Instant;
use tracing::{debug, error, info, warn};
use uima_cancel::{CancelExt as _, CancelToken};
use uima_lock::{Lock, LockKey, Ttl};
use uima_time::{Clock, SystemClock, TimestampExt as _};

use uima_metrics::{Gauge, metrics};
use uima_subsystem::Subsystem;

use crate::{Job, Locked, Measured};

#[cfg(test)]
mod tests;

/// The metrics of a [`Runner`], with the job's name as their `job_name` label, as
/// in its logs. Times are in unix seconds.
#[metrics(labels(job_name: &str))]
pub struct RunnerMetrics {
    /// When the runner started.
    #[metric(name = "job_started_timestamp_seconds")]
    started: Gauge,
}

/// When a job runs.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub behavior: Behavior,
    pub first_run: FirstRun,
}

uima_core::duration!(
    /// How often a job runs, within [`Period::MIN`]`..=`[`Period::MAX`].
    ///
    /// The shortest is a nanosecond. The longest is 100 years, far beyond a process's
    /// life, so the time of the next run can't overflow.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use uima_worker::periodic::Period;
    ///
    /// const HOURLY: Period = Period::from_secs(60 * 60);
    ///
    /// assert_eq!(HOURLY.get(), Duration::from_secs(3600));
    /// assert!(Period::new(Duration::ZERO).is_err());
    /// ```
    pub Period, range = Duration::from_nanos(1)..=Duration::from_secs(100 * 365 * 24 * 60 * 60)
);

/// How the next run is scheduled from the last one.
#[derive(Clone, Copy, Debug)]
pub enum Behavior {
    /// `every` after the last run started; a run that takes longer is followed right
    /// away.
    AfterStart { every: Period },
    /// `every` after the last run ended.
    AfterEnd { every: Period },
    /// On a grid of `every` from when the first run is due, without scheduling drift; a
    /// run that takes longer skips the slots it overran.
    Aligned { every: Period },
}

/// When the first run happens.
#[derive(Clone, Copy, Debug)]
pub enum FirstRun {
    /// As soon as the runner starts.
    Immediately,
    /// Once [`Behavior`]'s `every` has passed.
    OnSchedule,
}

/// A [`Subsystem`] that runs a [`Job`] on its [`Config`] until cancelled.
///
/// A failed run is logged and the job runs again on schedule; a run that panics is
/// logged and counts as failed.
///
/// An alert on the age of the last success, or of the start until one succeeds,
/// finds a job that stopped or keeps failing. Taking the latest across instances,
/// over a window longer than a period plus the threshold, keeps it through
/// restarts; counting only the jobs a runner runs now drops a job that was removed
/// or renamed, as this alert does.
///
/// ```promql
/// (
///   time() - max by (job_name) (
///     max_over_time(job_last_success_timestamp_seconds[24h])
///     or job_started_timestamp_seconds
///   )
///   and on (job_name) job_started_timestamp_seconds
/// ) > 3600
/// ```
///
/// Once cancelled, it ends without waiting for the next run, and a run in progress
/// finishes first, as long as [`Subsystem::run`] is awaited to the end; dropping it
/// drops the run where it is. If that run fails, [`Subsystem::run`] gives its
/// error.
pub struct Runner<J> {
    job: J,
    config: Config,
}

impl<J: Job> Runner<Measured<J>> {
    /// A runner of `job`, [`Measured`], on `config`.
    pub fn new(job: J, config: Config) -> Self {
        Runner::of(Measured::new(job), config)
    }

    /// The runner, running `job` [`Locked`], on the lock on `key` from `lock` for
    /// `ttl`.
    ///
    /// A run another instance holds the lock for keeps no metrics of `job`'s.
    pub fn on_one_instance<L: Lock>(
        self,
        lock: L,
        key: LockKey,
        ttl: Ttl,
    ) -> Runner<Locked<Measured<J>, L>> {
        Runner {
            job: Locked::new(self.job, lock, key, ttl),
            config: self.config,
        }
    }
}

impl<J: Job> Runner<J> {
    /// A runner of `job` as it is, on `config`.
    fn of(job: J, config: Config) -> Self {
        Self { job, config }
    }
}

impl<J: Job> Subsystem for Runner<J> {
    fn name(&self) -> &str {
        self.job.name()
    }

    async fn run(self, cancel: CancelToken) -> anyhow::Result<()> {
        self.run_on(cancel, &SystemClock).await
    }
}

impl<J: Job> Runner<J> {
    /// [`Subsystem::run`], reading the time it started from `clock`.
    async fn run_on(mut self, cancel: CancelToken, clock: &impl Clock) -> anyhow::Result<()> {
        // Owned, since each run borrows the job mutably.
        let name = self.job.name().to_owned();
        let job_name = name.as_str();

        RunnerMetrics::with(job_name)
            .started()
            .set(clock.now().unix_seconds());

        info!(job_name, "started");

        let behavior = self.config.behavior;

        let launched = Instant::now();
        let mut next = match self.config.first_run {
            FirstRun::Immediately => launched,
            FirstRun::OnSchedule => launched + behavior.every().get(),
        };

        // Checked again after the wait, which may see its time come and the cancel at once.
        while tokio::time::sleep_until(next)
            .until_cancelled(&cancel)
            .await
            .is_some_and(|()| !cancel.is_cancelled())
        {
            let scheduled = next;
            let started = Instant::now();

            // Called inside the caught future, so a panic before `run_once` gives its future is
            // caught too.
            let ran = AssertUnwindSafe(async { self.job.run_once(&cancel).await })
                .catch_unwind()
                .await;

            let finished = Instant::now();
            next = behavior.next_run(Ran {
                scheduled,
                started,
                finished,
            });
            let took = finished - started;

            let stopping = cancel.is_cancelled();
            match (ran, stopping) {
                (Ok(Ok(())), _) => debug!(job_name, ?took, "run ended"),
                (Ok(Err(error)), true) => {
                    return Err(error.context(format!("{job_name} failed while stopping")));
                }
                (Ok(Err(error)), false) => {
                    warn!(job_name, ?took, error = &*error, "run failed");
                }
                (Err(panic), true) => {
                    return Err(
                        panic_error(panic).context(format!("{job_name} panicked while stopping"))
                    );
                }
                (Err(panic), false) => {
                    let error = panic_error(panic);
                    error!(job_name, ?took, error = &*error, "run panicked");
                }
            }
        }

        info!(job_name, "stopped");
        Ok(())
    }
}

impl Behavior {
    fn every(self) -> Period {
        match self {
            Self::AfterStart { every } | Self::AfterEnd { every } | Self::Aligned { every } => {
                every
            }
        }
    }

    /// When the run after `ran` is due.
    fn next_run(self, ran: Ran) -> Instant {
        let Ran {
            scheduled,
            started,
            finished,
        } = ran;
        let every = self.every().get();
        match self {
            Self::AfterStart { .. } => started + every,
            Self::AfterEnd { .. } => finished + every,
            Self::Aligned { .. } => {
                // The first slot at or after `finished`, but always a later one than `scheduled`.
                let overran = finished.saturating_duration_since(scheduled);
                let slots = overran.as_nanos().div_ceil(every.as_nanos()).max(1);
                // At most `overran + every`, so it fits.
                let ahead = Duration::from_nanos_u128(every.as_nanos() * slots);
                scheduled + ahead
            }
        }
    }
}

/// When a run was scheduled for, and when it started and finished.
#[derive(Clone, Copy)]
struct Ran {
    scheduled: Instant,
    started: Instant,
    finished: Instant,
}

/// A panic as an error, with the message it was raised with when it has one.
fn panic_error(panic: Box<dyn Any + Send>) -> anyhow::Error {
    let message = panic
        .downcast::<String>()
        .map(|message| *message)
        .or_else(|panic| {
            panic
                .downcast::<&str>()
                .map(|message| (*message).to_owned())
        })
        .unwrap_or_else(|_| "no message".to_owned());
    anyhow::anyhow!(message)
}
