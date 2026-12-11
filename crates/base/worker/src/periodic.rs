//! Running a job over and over on a schedule.
//!
//! # Metrics
//!
//! A [`Runner`] keeps the [`RunnerMetrics`], and runs its job [`Measured`], which
//! keeps the [`JobMetrics`](crate::JobMetrics) of each run.

use std::any::Any;
use std::panic::AssertUnwindSafe;
use std::time::Duration;

use anyhow::Context as _;
use croner::errors::CronError;
use futures_util::FutureExt as _;
use tokio::time::Instant;
use tracing::{debug, error, info, warn};
use uima_cancel::{CancelExt as _, CancelToken};
use uima_lock::{Lock, LockKey, Ttl};
use uima_time::jiff::Timestamp;
use uima_time::{Clock, SystemClock, TimestampExt as _};

use uima_metrics::{Gauge, metrics};
use uima_subsystem::Subsystem;

use crate::{Job, Locked, Measured};

mod cron;
#[cfg(test)]
mod tests;

pub use self::cron::{CronSchedule, InvalidCronSchedule};

/// The longest a cron schedule's wait goes without reading the clock again, so a
/// clock set forward while it waits delays a run by at most this.
const RECHECK: Duration = Duration::from_secs(60);

/// The metrics of a [`Runner`], with the job's name as their `job_name` label, as
/// in its logs.
///
/// Times are in unix seconds.
#[metrics(labels(job_name: &str))]
pub struct RunnerMetrics {
    /// When the runner started.
    #[metric(name = "job_started_timestamp_seconds")]
    started: Gauge,
}

/// When a job runs.
#[derive(Clone, Debug)]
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
#[derive(Clone, Debug)]
pub enum Behavior {
    /// `every` after the last run started.
    ///
    /// A run that takes longer is followed right away.
    AfterStart { every: Period },
    /// `every` after the last run ended.
    AfterEnd { every: Period },
    /// On a grid of `every` from when the first run is due, without scheduling drift.
    ///
    /// A run that takes longer skips the slots it overran.
    Aligned { every: Period },
    /// At each time `schedule` matches on the clock.
    ///
    /// A run that takes longer skips the times it overran, and a time missed while no
    /// runner ran isn't made up.
    ///
    /// [`Runner::on_one_instance`] runs one instance at a time, not each time once. Its
    /// lock is let go once a run ends, so an instance whose clock is behind another's
    /// can take it then and run the same time again; a job that must run once a time
    /// keeps the times it ran.
    Cron { schedule: CronSchedule },
}

/// When the first run happens.
#[derive(Clone, Copy, Debug)]
pub enum FirstRun {
    /// As soon as the runner starts.
    Immediately,
    /// Once [`Behavior`]'s `every` has passed, or at the first time its `schedule`
    /// matches.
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
/// drops the run where it is.
///
/// # Errors
///
/// [`Subsystem::run`] fails when the run in progress at cancellation fails or
/// panics, and when a [`CronSchedule`] has no time left to run, such as
/// `0 0 30 2 *`, at the start or after a run.
///
/// # Panics
///
/// [`Subsystem::run`] panics when [`SystemClock`]'s `now` does, for a system clock
/// outside jiff's range.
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

        let Config {
            behavior,
            first_run,
        } = self.config;

        let launched = Instant::now();
        let mut next = match first_run {
            FirstRun::Immediately => Due::At(launched),
            FirstRun::OnSchedule => behavior
                .first_due(launched, clock.now())
                .with_context(|| format!("{job_name} has no time to run on its schedule"))?,
        };

        // Checked again after the wait, which may see its time come and the cancel at once.
        while wait_for(next, clock, &cancel).await && !cancel.is_cancelled() {
            let started = Instant::now();

            // Called inside the caught future, so a panic before `run_once` gives its future is
            // caught too.
            let ran = AssertUnwindSafe(async { self.job.run_once(&cancel).await })
                .catch_unwind()
                .await;

            let finished = Instant::now();
            let due = behavior.next_due(
                Ran {
                    due: next,
                    started,
                    finished,
                },
                clock.now(),
            );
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
            next = due.with_context(|| format!("{job_name} has no next time on its schedule"))?;
        }

        info!(job_name, "stopped");
        Ok(())
    }
}

impl Behavior {
    /// When the first run is due, without one right away, for a runner launched at
    /// `launched`, at `now` on the clock.
    fn first_due(&self, launched: Instant, now: Timestamp) -> Result<Due, CronError> {
        match self {
            Self::AfterStart { every } | Self::AfterEnd { every } | Self::Aligned { every } => {
                Ok(Due::At(launched + every.get()))
            }
            Self::Cron { schedule } => schedule.next_after(now).map(Due::On),
        }
    }

    /// When the run after `ran` is due, at `now` on the clock once it finished.
    fn next_due(&self, ran: Ran, now: Timestamp) -> Result<Due, CronError> {
        let Ran {
            due,
            started,
            finished,
        } = ran;
        let at = match self {
            Self::AfterStart { every } => started + every.get(),
            Self::AfterEnd { every } => finished + every.get(),
            Self::Aligned { every } => {
                let every = every.get();
                // Only a cron schedule's run is due on the clock.
                let scheduled = match due {
                    Due::At(at) => at,
                    Due::On(_) => started,
                };
                // The first slot at or after `finished`, but always a later one than `scheduled`.
                let overran = finished.saturating_duration_since(scheduled);
                let slots = overran.as_nanos().div_ceil(every.as_nanos()).max(1);
                // At most `overran + every`, so it fits.
                let ahead = Duration::from_nanos_u128(every.as_nanos() * slots);
                scheduled + ahead
            }
            Self::Cron { schedule } => {
                // Never before the time this run was due, so a clock set back past it doesn't run
                // that time again.
                let after = match due {
                    Due::On(on) => now.max(on),
                    Due::At(_) => now,
                };
                return schedule.next_after(after).map(Due::On);
            }
        };
        Ok(Due::At(at))
    }
}

/// When a run is due, at an instant of tokio's clock for a period, or at a time on
/// the clock for a cron schedule.
#[derive(Clone, Copy, Debug)]
enum Due {
    At(Instant),
    On(Timestamp),
}

/// Waits until `due`, giving whether it came before `cancel` did.
async fn wait_for(due: Due, clock: &impl Clock, cancel: &CancelToken) -> bool {
    match due {
        Due::At(at) => tokio::time::sleep_until(at)
            .until_cancelled(cancel)
            .await
            .is_some(),
        // The clock is read again after each sleep, as it may have been set back or forward
        // meanwhile.
        Due::On(on) => loop {
            let Some(left) = on
                .checked_duration_since(clock.now())
                .filter(|left| !left.is_zero())
            else {
                return true;
            };
            if tokio::time::sleep(left.min(RECHECK))
                .until_cancelled(cancel)
                .await
                .is_none()
            {
                return false;
            }
        },
    }
}

/// When a run was due, and when it started and finished.
#[derive(Clone, Copy)]
struct Ran {
    due: Due,
    started: Instant,
    finished: Instant,
}

/// A panic as an error, with the message it was raised with when it has one.
pub(crate) fn panic_error(panic: Box<dyn Any + Send>) -> anyhow::Error {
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
